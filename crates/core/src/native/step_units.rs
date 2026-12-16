//! STEP schema, unit and tolerance metadata (X1.2).
//!
//! This module reads the header schema and representation contexts of a parsed
//! [`StepFile`] and resolves the length unit, plane-angle unit and
//! `UNCERTAINTY_MEASURE_WITH_UNIT` values to millimetres and radians.
//! Conversion-based units (`INCH`, `FOOT`, `DEGREE`, ...) are resolved through
//! their `MEASURE_WITH_UNIT` conversion factors, including chained conversions.
//!
//! All failures carry a stable code on [`StepError`]: `STEP_SYNTAX`,
//! `STEP_UNSUPPORTED_ENTITY`, `STEP_INVALID_UNITS` or
//! `STEP_DANGLING_REFERENCE` (plus parser codes such as
//! `STEP_REFERENCE_CYCLE` when they originate in [`super::step`]).

use std::collections::{HashMap, HashSet};
use std::fmt;

use super::step::{self, Entity, Instance, Parameter, ParseError, Record, StepFile};

pub use super::step::{STEP_DANGLING_REFERENCE, STEP_SYNTAX};

/// A unit chain uses an entity that is not supported here.
pub const STEP_UNSUPPORTED_ENTITY: &str = "STEP_UNSUPPORTED_ENTITY";
/// A unit definition, conversion factor or context assignment is malformed.
pub const STEP_INVALID_UNITS: &str = "STEP_INVALID_UNITS";

/// Failure while extracting schema, units or uncertainty from a STEP file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepError {
    pub code: &'static str,
    pub message: String,
    /// Instance id involved in the failure, when known.
    pub entity: Option<u64>,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl StepError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            entity: None,
            line: None,
            column: None,
        }
    }

    pub fn with_entity(mut self, id: u64) -> Self {
        self.entity = Some(id);
        self
    }

    fn with_optional_entity(mut self, id: Option<u64>) -> Self {
        if self.entity.is_none() {
            self.entity = id;
        }
        self
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new(STEP_INVALID_UNITS, message)
    }

    fn unsupported(instance: &Instance, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        let label = entity_label(instance);
        let message = if detail.is_empty() {
            format!("unsupported entity {label}")
        } else {
            format!("unsupported entity {label}: {detail}")
        };
        Self::new(STEP_UNSUPPORTED_ENTITY, message).with_entity(instance.id)
    }
}

impl From<ParseError> for StepError {
    fn from(error: ParseError) -> Self {
        Self {
            code: error.code,
            message: error.message,
            entity: None,
            line: Some(error.line),
            column: Some(error.column),
        }
    }
}

impl fmt::Display for StepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(entity) = self.entity {
            write!(f, " (#{entity})")?;
        }
        if let (Some(line), Some(column)) = (self.line, self.column) {
            write!(f, " at line {line}, column {column}")?;
        }
        Ok(())
    }
}

impl std::error::Error for StepError {}

/// The exchange schema declared by `FILE_SCHEMA`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepSchema {
    Ap203,
    Ap214,
    Ap242,
    /// Unrecognized (or missing) schema string, retaining the declared text.
    Unknown(String),
}

impl StepSchema {
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Ap203 => "AP203",
            Self::Ap214 => "AP214",
            Self::Ap242 => "AP242",
            Self::Unknown(value) => value,
        }
    }
}

/// A STEP length unit with its scale to millimetres.
#[derive(Clone, Debug, PartialEq)]
pub struct LengthUnit {
    pub name: String,
    /// Millimetres per one unit of this length unit.
    pub mm_per_unit: f64,
}

impl LengthUnit {
    pub fn to_mm(&self, value: f64) -> f64 {
        value * self.mm_per_unit
    }

    pub fn from_mm(&self, value_mm: f64) -> f64 {
        value_mm / self.mm_per_unit
    }

    pub fn point_to_mm(&self, point: [f64; 3]) -> [f64; 3] {
        [
            self.to_mm(point[0]),
            self.to_mm(point[1]),
            self.to_mm(point[2]),
        ]
    }
}

/// Convert a value from `unit` to millimetres.
pub fn length_to_mm(value: f64, unit: &LengthUnit) -> f64 {
    unit.to_mm(value)
}

/// Convert a value from one length unit to another.
pub fn convert_length(value: f64, from: &LengthUnit, to: &LengthUnit) -> f64 {
    value * from.mm_per_unit / to.mm_per_unit
}

/// A STEP plane-angle unit with its scale to radians.
#[derive(Clone, Debug, PartialEq)]
pub struct AngleUnit {
    pub name: String,
    /// Radians per one unit of this plane-angle unit.
    pub rad_per_unit: f64,
}

impl AngleUnit {
    pub fn to_rad(&self, value: f64) -> f64 {
        value * self.rad_per_unit
    }

    pub fn from_rad(&self, value_rad: f64) -> f64 {
        value_rad / self.rad_per_unit
    }
}

/// Convert a value from `unit` to radians.
pub fn angle_to_rad(value: f64, unit: &AngleUnit) -> f64 {
    unit.to_rad(value)
}

/// Convert a value from one plane-angle unit to another.
pub fn convert_angle(value: f64, from: &AngleUnit, to: &AngleUnit) -> f64 {
    value * from.rad_per_unit / to.rad_per_unit
}

/// Units and uncertainty associated with one representation context.
#[derive(Clone, Debug, PartialEq)]
pub struct RepresentationUnits {
    pub context_id: u64,
    /// Representation instances that reference this context.
    pub representation_ids: Vec<u64>,
    pub length_unit: LengthUnit,
    pub angle_unit: AngleUnit,
    /// Effective uncertainty in millimetres, falling back to the global value.
    pub uncertainty_mm: Option<f64>,
}

impl RepresentationUnits {
    pub fn length_to_mm(&self, value: f64) -> f64 {
        self.length_unit.to_mm(value)
    }

    pub fn angle_to_rad(&self, value: f64) -> f64 {
        self.angle_unit.to_rad(value)
    }

    pub fn uncertainty_mm(&self) -> Option<f64> {
        self.uncertainty_mm
    }
}

/// Schema, default units, global uncertainty and per-context unit assignments
/// extracted from a STEP exchange structure.
#[derive(Clone, Debug, PartialEq)]
pub struct StepMetadata {
    pub schema: StepSchema,
    /// Default/global length unit (first complete context, or file scan).
    pub length_unit: LengthUnit,
    /// Default/global plane-angle unit.
    pub angle_unit: AngleUnit,
    /// Conservative global uncertainty in millimetres (maximum assigned).
    pub uncertainty_mm: Option<f64>,
    /// Every representation context carrying units or uncertainty.
    pub representations: Vec<RepresentationUnits>,
}

impl StepMetadata {
    /// Parse raw Part 21 bytes and resolve schema, units and uncertainty.
    pub fn parse(input: impl AsRef<[u8]>) -> Result<Self, StepError> {
        let file = step::parse(input.as_ref()).map_err(StepError::from)?;
        Self::from_step_file(&file)
    }

    /// Resolve schema, units and uncertainty from an already parsed file.
    pub fn from_step_file(file: &StepFile) -> Result<Self, StepError> {
        let schema = detect_schema(file);
        let raw_contexts = parse_contexts(file)?;
        let (length_unit, angle_unit, uncertainty_mm) =
            discover_global_units(file, &raw_contexts)?;
        let links = representation_links(file, &raw_contexts);
        let representations = raw_contexts
            .into_iter()
            .map(|context| {
                let representation_ids = links.get(&context.id).cloned().unwrap_or_default();
                RepresentationUnits {
                    context_id: context.id,
                    representation_ids,
                    length_unit: context
                        .length
                        .unwrap_or_else(|| length_unit.clone()),
                    angle_unit: context.angle.unwrap_or_else(|| angle_unit.clone()),
                    uncertainty_mm: context.uncertainty.or(uncertainty_mm),
                }
            })
            .collect();
        Ok(Self {
            schema,
            length_unit,
            angle_unit,
            uncertainty_mm,
            representations,
        })
    }

    /// Convert a value in the default length unit to millimetres.
    pub fn length_to_mm(&self, value: f64) -> f64 {
        self.length_unit.to_mm(value)
    }

    /// Convert a value in the default plane-angle unit to radians.
    pub fn angle_to_rad(&self, value: f64) -> f64 {
        self.angle_unit.to_rad(value)
    }

    /// Global uncertainty in millimetres, when the file assigns one.
    pub fn uncertainty_mm(&self) -> Option<f64> {
        self.uncertainty_mm
    }

    /// Units for a representation instance (`SHAPE_REPRESENTATION`, etc.).
    pub fn representation_units(&self, representation_id: u64) -> Option<&RepresentationUnits> {
        self.representations
            .iter()
            .find(|units| units.representation_ids.contains(&representation_id))
    }

    /// Units for a representation context instance.
    pub fn context_units(&self, context_id: u64) -> Option<&RepresentationUnits> {
        self.representations
            .iter()
            .find(|units| units.context_id == context_id)
    }

    pub fn length_unit_for_representation(&self, representation_id: u64) -> &LengthUnit {
        self.representation_units(representation_id)
            .map(|units| &units.length_unit)
            .unwrap_or(&self.length_unit)
    }

    pub fn angle_unit_for_representation(&self, representation_id: u64) -> &AngleUnit {
        self.representation_units(representation_id)
            .map(|units| &units.angle_unit)
            .unwrap_or(&self.angle_unit)
    }

    /// Convert a value in a representation's length unit to millimetres.
    pub fn length_to_mm_for(&self, representation_id: u64, value: f64) -> f64 {
        self.length_unit_for_representation(representation_id)
            .to_mm(value)
    }

    /// Convert a value in a representation's plane-angle unit to radians.
    pub fn angle_to_rad_for(&self, representation_id: u64, value: f64) -> f64 {
        self.angle_unit_for_representation(representation_id)
            .to_rad(value)
    }

    /// Uncertainty for a representation, falling back to the global value.
    pub fn uncertainty_mm_for(&self, representation_id: u64) -> Option<f64> {
        self.representation_units(representation_id)
            .and_then(|units| units.uncertainty_mm)
            .or(self.uncertainty_mm)
    }

    pub fn point_to_mm(&self, point: [f64; 3]) -> [f64; 3] {
        self.length_unit.point_to_mm(point)
    }

    pub fn point_to_mm_for(&self, representation_id: u64, point: [f64; 3]) -> [f64; 3] {
        self.length_unit_for_representation(representation_id)
            .point_to_mm(point)
    }
}

/// Parse raw Part 21 bytes and resolve schema, units and uncertainty.
pub fn parse_metadata(input: impl AsRef<[u8]>) -> Result<StepMetadata, StepError> {
    StepMetadata::parse(input)
}

/// Detect the schema declared by `FILE_SCHEMA`.
pub fn detect_schema(file: &StepFile) -> StepSchema {
    let mut unknown = String::new();
    for entity in &file.header.entities {
        if !entity.name.eq_ignore_ascii_case("FILE_SCHEMA") {
            continue;
        }
        let mut strings = Vec::new();
        for parameter in &entity.parameters {
            collect_strings(parameter, &mut strings);
        }
        for value in strings {
            if unknown.is_empty() {
                unknown = value.clone();
            }
            if let Some(schema) = classify_schema(&value) {
                return schema;
            }
        }
    }
    StepSchema::Unknown(unknown)
}

fn collect_strings(parameter: &Parameter, out: &mut Vec<String>) {
    match parameter {
        Parameter::String(value) => out.push(value.clone()),
        Parameter::List(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        Parameter::Typed { parameters, .. } => {
            for item in parameters {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

fn classify_schema(value: &str) -> Option<StepSchema> {
    let upper = value.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return None;
    }
    if upper.contains("AP242") || upper.contains("MANAGED_MODEL_BASED_3D_ENGINEERING") {
        Some(StepSchema::Ap242)
    } else if upper.contains("CONFIG_CONTROL_DESIGN") || upper.contains("AP203") {
        Some(StepSchema::Ap203)
    } else if upper.contains("AUTOMOTIVE_DESIGN") || upper.contains("AP214") {
        Some(StepSchema::Ap214)
    } else {
        None
    }
}

/// Return every record of an instance in source order.
pub fn instance_records(instance: &Instance) -> &[Record] {
    match &instance.entity {
        Entity::Simple(record) => std::slice::from_ref(record),
        Entity::Complex(records) => records.as_slice(),
    }
}

/// Find a record by name in a simple or complex instance (case-insensitive).
pub fn find_record<'a>(instance: &'a Instance, name: &str) -> Option<&'a Record> {
    instance_records(instance)
        .iter()
        .find(|record| record.name.eq_ignore_ascii_case(name))
}

/// Unwrap a typed parameter into its type name and argument slice.
pub fn unwrap_typed<'a>(parameter: &'a Parameter) -> Option<(&'a str, &'a [Parameter])> {
    match parameter {
        Parameter::Typed { name, parameters } => Some((name.as_str(), parameters.as_slice())),
        _ => None,
    }
}

/// Resolve a reference parameter (`#id`), including simple typed wrappers.
pub fn resolve_reference(parameter: &Parameter) -> Result<u64, StepError> {
    match parameter {
        Parameter::Reference(id) => Ok(*id),
        Parameter::Typed { parameters, .. } if parameters.len() == 1 => {
            resolve_reference(&parameters[0])
        }
        other => Err(StepError::invalid(format!(
            "expected #id reference, found {}",
            describe_parameter(other)
        ))),
    }
}

/// Resolve a string parameter, including simple typed wrappers.
pub fn resolve_string(parameter: &Parameter) -> Result<&str, StepError> {
    match parameter {
        Parameter::String(value) => Ok(value.as_str()),
        Parameter::Typed { parameters, .. } if parameters.len() == 1 => {
            resolve_string(&parameters[0])
        }
        other => Err(StepError::invalid(format!(
            "expected string, found {}",
            describe_parameter(other)
        ))),
    }
}

/// Resolve an enumeration parameter (`.MILLI.`), including typed wrappers.
pub fn resolve_enumeration(parameter: &Parameter) -> Result<&str, StepError> {
    match parameter {
        Parameter::Enumeration(value) => Ok(value.as_str()),
        Parameter::Typed { parameters, .. } if parameters.len() == 1 => {
            resolve_enumeration(&parameters[0])
        }
        other => Err(StepError::invalid(format!(
            "expected .ENUMERATION., found {}",
            describe_parameter(other)
        ))),
    }
}

/// Resolve a numeric parameter, unwrapping typed parameters such as
/// `LENGTH_MEASURE(25.4)`.
pub fn resolve_number(parameter: &Parameter) -> Result<f64, StepError> {
    match parameter {
        Parameter::Number(value) => Ok(*value),
        Parameter::Typed { parameters, .. } if parameters.len() == 1 => {
            resolve_number(&parameters[0])
        }
        Parameter::List(items) if items.len() == 1 => resolve_number(&items[0]),
        other => Err(StepError::invalid(format!(
            "expected number, found {}",
            describe_parameter(other)
        ))),
    }
}

fn describe_parameter(parameter: &Parameter) -> String {
    match parameter {
        Parameter::Omitted => "$".into(),
        Parameter::Derived => "*".into(),
        Parameter::Number(value) => format!("number {value}"),
        Parameter::String(value) => format!("string {value:?}"),
        Parameter::Enumeration(value) => format!(".{value}."),
        Parameter::Reference(id) => format!("#{id}"),
        Parameter::List(_) => "a list".into(),
        Parameter::Typed { name, .. } => format!("{name}(...)"),
    }
}

fn entity_label(instance: &Instance) -> String {
    match &instance.entity {
        Entity::Simple(record) => record.name.clone(),
        Entity::Complex(records) => {
            if records.is_empty() {
                "complex".into()
            } else {
                records
                    .iter()
                    .map(|record| record.name.as_str())
                    .collect::<Vec<_>>()
                    .join("+")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitDimension {
    Length,
    PlaneAngle,
    SolidAngle,
}

impl UnitDimension {
    fn label(self) -> &'static str {
        match self {
            Self::Length => "length",
            Self::PlaneAngle => "plane angle",
            Self::SolidAngle => "solid angle",
        }
    }
}

fn lookup<'a>(file: &'a StepFile, id: u64) -> Result<&'a Instance, StepError> {
    file.instance(id).ok_or_else(|| {
        StepError::new(
            STEP_DANGLING_REFERENCE,
            format!("instance #{id} is not defined"),
        )
        .with_entity(id)
    })
}

fn unit_marker_dimension(instance: &Instance) -> Result<Option<UnitDimension>, StepError> {
    let mut found: Option<UnitDimension> = None;
    for record in instance_records(instance) {
        let dimension = match record.name.as_str() {
            "LENGTH_UNIT" => Some(UnitDimension::Length),
            "PLANE_ANGLE_UNIT" => Some(UnitDimension::PlaneAngle),
            "SOLID_ANGLE_UNIT" => Some(UnitDimension::SolidAngle),
            _ => None,
        };
        let Some(dimension) = dimension else {
            continue;
        };
        if let Some(previous) = found {
            if previous != dimension {
                return Err(StepError::invalid(format!(
                    "unit #{} declares both {} and {}",
                    instance.id,
                    previous.label(),
                    dimension.label()
                ))
                .with_entity(instance.id));
            }
        }
        found = Some(dimension);
    }
    Ok(found)
}

fn looks_like_unit(instance: &Instance) -> bool {
    instance_records(instance).iter().any(|record| {
        matches!(
            record.name.as_str(),
            "SI_UNIT"
                | "CONVERSION_BASED_UNIT"
                | "LENGTH_UNIT"
                | "PLANE_ANGLE_UNIT"
                | "SOLID_ANGLE_UNIT"
        )
    })
}

fn merge_optional_dimensions(
    left: Option<UnitDimension>,
    right: Option<UnitDimension>,
    entity: Option<u64>,
) -> Result<Option<UnitDimension>, StepError> {
    match (left, right) {
        (Some(a), Some(b)) if a != b => Err(StepError::invalid(format!(
            "measure declares both {} and {}",
            a.label(),
            b.label()
        ))
        .with_optional_entity(entity)),
        (Some(a), _) => Ok(Some(a)),
        (None, Some(b)) => Ok(Some(b)),
        (None, None) => Ok(None),
    }
}

fn measure_dimension_from_name(name: &str) -> Option<UnitDimension> {
    if name.contains("PLANE_ANGLE") {
        Some(UnitDimension::PlaneAngle)
    } else if name.contains("SOLID_ANGLE") {
        Some(UnitDimension::SolidAngle)
    } else if name.contains("LENGTH") {
        Some(UnitDimension::Length)
    } else {
        None
    }
}

fn resolve_measure_number(
    parameter: &Parameter,
    entity: Option<u64>,
) -> Result<(f64, Option<UnitDimension>), StepError> {
    match parameter {
        Parameter::Number(value) => Ok((*value, None)),
        Parameter::Typed { name, parameters } => {
            let dimension = measure_dimension_from_name(name);
            if dimension.is_none() && name.ends_with("_MEASURE") {
                return Err(StepError::new(
                    STEP_UNSUPPORTED_ENTITY,
                    format!("unsupported measure type {name}"),
                )
                .with_optional_entity(entity));
            }
            if parameters.len() != 1 {
                return Err(StepError::invalid(format!(
                    "measure type {name} expects one value, found {}",
                    parameters.len()
                ))
                .with_optional_entity(entity));
            }
            let (value, inner) = resolve_measure_number(&parameters[0], entity)?;
            let dimension = merge_optional_dimensions(dimension, inner, entity)?;
            Ok((value, dimension))
        }
        Parameter::List(items) if items.len() == 1 => {
            resolve_measure_number(&items[0], entity)
        }
        other => Err(StepError::invalid(format!(
            "expected numeric measure, found {}",
            describe_parameter(other)
        ))
        .with_optional_entity(entity)),
    }
}

fn measure_with_unit_record_dimension(name: &str) -> Option<Option<UnitDimension>> {
    match name {
        "MEASURE_WITH_UNIT" => Some(None),
        "LENGTH_MEASURE_WITH_UNIT" => Some(Some(UnitDimension::Length)),
        "PLANE_ANGLE_MEASURE_WITH_UNIT" => Some(Some(UnitDimension::PlaneAngle)),
        "SOLID_ANGLE_MEASURE_WITH_UNIT" => Some(Some(UnitDimension::SolidAngle)),
        "UNCERTAINTY_MEASURE_WITH_UNIT" => None,
        _ if name.ends_with("_MEASURE_WITH_UNIT") => Some(None),
        _ => None,
    }
}

fn parse_measure_with_unit_any(
    file: &StepFile,
    id: u64,
) -> Result<(f64, u64, Option<UnitDimension>), StepError> {
    let instance = lookup(file, id)?;
    let mut selected = None;
    for record in instance_records(instance) {
        if let Some(dimension) = measure_with_unit_record_dimension(&record.name) {
            selected = Some((record, dimension));
            break;
        }
    }
    let Some((record, record_dimension)) = selected else {
        return Err(StepError::unsupported(
            instance,
            "expected MEASURE_WITH_UNIT",
        ));
    };
    if record.parameters.len() < 2 {
        return Err(StepError::invalid(format!(
            "instance #{} has {} parameters, expected value and unit",
            instance.id,
            record.parameters.len()
        ))
        .with_entity(instance.id));
    }
    let (value, value_dimension) =
        resolve_measure_number(&record.parameters[0], Some(instance.id))?;
    if !value.is_finite() {
        return Err(StepError::invalid(format!(
            "instance #{} has a non-finite measure value",
            instance.id
        ))
        .with_entity(instance.id));
    }
    let dimension = merge_optional_dimensions(record_dimension, value_dimension, Some(instance.id))?;
    let unit_ref = resolve_reference(&record.parameters[1])
        .map_err(|error| error.with_entity(instance.id))?;
    Ok((value, unit_ref, dimension))
}

fn si_unit_parts<'a>(
    record: &'a Record,
    id: u64,
) -> Result<(Option<&'a str>, &'a str), StepError> {
    if record.parameters.len() < 2 {
        return Err(StepError::invalid(format!(
            "instance #{id} SI_UNIT expects prefix and unit name"
        ))
        .with_entity(id));
    }
    let prefix = match &record.parameters[0] {
        Parameter::Omitted => None,
        Parameter::Enumeration(value) => Some(value.as_str()),
        other => {
            return Err(StepError::invalid(format!(
                "instance #{id} SI_UNIT prefix is {}, expected $ or .PREFIX.",
                describe_parameter(other)
            ))
            .with_entity(id))
        }
    };
    let name = resolve_enumeration(&record.parameters[1])
        .map_err(|error| error.with_entity(id))?;
    Ok((prefix, name))
}

fn si_prefix_factor(prefix: Option<&str>, id: u64) -> Result<f64, StepError> {
    let Some(prefix) = prefix else {
        return Ok(1.0);
    };
    let factor = match prefix.to_ascii_uppercase().as_str() {
        "EXA" => 1e18,
        "PETA" => 1e15,
        "TERA" => 1e12,
        "GIGA" => 1e9,
        "MEGA" => 1e6,
        "KILO" => 1e3,
        "HECTO" => 1e2,
        "DECA" => 1e1,
        "DECI" => 1e-1,
        "CENTI" => 1e-2,
        "MILLI" => 1e-3,
        "MICRO" => 1e-6,
        "NANO" => 1e-9,
        "PICO" => 1e-12,
        "FEMTO" => 1e-15,
        "ATTO" => 1e-18,
        _ => {
            return Err(StepError::invalid(format!(
                "instance #{id} uses unsupported SI prefix .{prefix}."
            ))
            .with_entity(id))
        }
    };
    Ok(factor)
}

fn conversion_based_parts<'a>(
    record: &'a Record,
    id: u64,
) -> Result<(&'a str, u64), StepError> {
    if record.parameters.len() < 2 {
        return Err(StepError::invalid(format!(
            "instance #{id} CONVERSION_BASED_UNIT expects name and conversion factor"
        ))
        .with_entity(id));
    }
    let name = resolve_string(&record.parameters[0])
        .map_err(|error| error.with_entity(id))?;
    if name.trim().is_empty() {
        return Err(StepError::invalid(format!(
            "instance #{id} CONVERSION_BASED_UNIT has an empty name"
        ))
        .with_entity(id));
    }
    let factor = resolve_reference(&record.parameters[1])
        .map_err(|error| error.with_entity(id))?;
    Ok((name, factor))
}

fn classify_unit(file: &StepFile, id: u64) -> Result<UnitDimension, StepError> {
    let mut active = Vec::new();
    classify_unit_inner(file, id, &mut active)
}

fn classify_unit_inner(
    file: &StepFile,
    id: u64,
    active: &mut Vec<u64>,
) -> Result<UnitDimension, StepError> {
    if active.contains(&id) {
        return Err(StepError::invalid(format!(
            "cycle in unit conversion through #{id}"
        ))
        .with_entity(id));
    }
    active.push(id);
    let result = (|| {
        let instance = lookup(file, id)?;
        if let Some(dimension) = unit_marker_dimension(instance)? {
            return Ok(dimension);
        }
        let si = find_record(instance, "SI_UNIT");
        let conversion = find_record(instance, "CONVERSION_BASED_UNIT");
        match (si, conversion) {
            (Some(si), None) => {
                let (_prefix, name) = si_unit_parts(si, id)?;
                match name.to_ascii_uppercase().as_str() {
                    "METRE" | "METER" => Ok(UnitDimension::Length),
                    "RADIAN" => Ok(UnitDimension::PlaneAngle),
                    "STERADIAN" => Ok(UnitDimension::SolidAngle),
                    _ => Err(StepError::invalid(format!(
                        "instance #{id} uses unsupported SI unit .{name}."
                    ))
                    .with_entity(id)),
                }
            }
            (None, Some(conversion)) => {
                let (_name, factor_ref) = conversion_based_parts(conversion, id)?;
                let (_value, unit_ref, dimension) =
                    parse_measure_with_unit_any(file, factor_ref)?;
                if let Some(dimension) = dimension {
                    Ok(dimension)
                } else {
                    classify_unit_inner(file, unit_ref, active)
                }
            }
            (Some(_), Some(_)) => Err(StepError::invalid(format!(
                "unit #{id} has both SI_UNIT and CONVERSION_BASED_UNIT"
            ))
            .with_entity(id)),
            (None, None) => Err(StepError::unsupported(
                instance,
                "unit has neither SI_UNIT nor CONVERSION_BASED_UNIT",
            )),
        }
    })();
    active.pop();
    result
}

fn parse_length_unit(file: &StepFile, id: u64) -> Result<LengthUnit, StepError> {
    let mut active = Vec::new();
    parse_length_unit_inner(file, id, &mut active)
}

fn parse_length_unit_inner(
    file: &StepFile,
    id: u64,
    active: &mut Vec<u64>,
) -> Result<LengthUnit, StepError> {
    if active.contains(&id) {
        return Err(StepError::invalid(format!(
            "cycle in length unit conversion through #{id}"
        ))
        .with_entity(id));
    }
    active.push(id);
    let result = (|| {
        let instance = lookup(file, id)?;
        if let Some(dimension) = unit_marker_dimension(instance)? {
            if dimension != UnitDimension::Length {
                return Err(StepError::invalid(format!(
                    "unit #{id} is a {} unit, expected length",
                    dimension.label()
                ))
                .with_entity(id));
            }
        }
        let si = find_record(instance, "SI_UNIT");
        let conversion = find_record(instance, "CONVERSION_BASED_UNIT");
        match (si, conversion) {
            (Some(si), None) => {
                let (prefix, name) = si_unit_parts(si, id)?;
                if !name.eq_ignore_ascii_case("METRE") && !name.eq_ignore_ascii_case("METER") {
                    return Err(StepError::invalid(format!(
                        "instance #{id} SI_UNIT .{name}. is not a length unit"
                    ))
                    .with_entity(id));
                }
                let factor = si_prefix_factor(prefix, id)?;
                let label = prefix.unwrap_or("");
                Ok(LengthUnit {
                    name: format!("{label}{}", name.to_ascii_uppercase()),
                    mm_per_unit: 1000.0 * factor,
                })
            }
            (None, Some(conversion)) => {
                let (name, factor_ref) = conversion_based_parts(conversion, id)?;
                let (value, unit_ref, dimension) =
                    parse_measure_with_unit_any(file, factor_ref)?;
                if let Some(dimension) = dimension {
                    if dimension != UnitDimension::Length {
                        return Err(StepError::invalid(format!(
                            "length conversion factor #{} is a {} measure, expected length",
                            factor_ref,
                            dimension.label()
                        ))
                        .with_entity(factor_ref));
                    }
                }
                if !value.is_finite() || value <= 0.0 {
                    return Err(StepError::invalid(format!(
                        "length conversion factor #{} must be positive and finite, found {value}",
                        factor_ref
                    ))
                    .with_entity(factor_ref));
                }
                let base = parse_length_unit_inner(file, unit_ref, active)?;
                let mm_per_unit = value * base.mm_per_unit;
                if !mm_per_unit.is_finite() || mm_per_unit <= 0.0 {
                    return Err(StepError::invalid(format!(
                        "instance #{id} produces an invalid length scale"
                    ))
                    .with_entity(id));
                }
                Ok(LengthUnit {
                    name: name.to_string(),
                    mm_per_unit,
                })
            }
            (Some(_), Some(_)) => Err(StepError::invalid(format!(
                "unit #{id} has both SI_UNIT and CONVERSION_BASED_UNIT"
            ))
            .with_entity(id)),
            (None, None) => Err(StepError::unsupported(
                instance,
                "length unit has neither SI_UNIT nor CONVERSION_BASED_UNIT",
            )),
        }
    })();
    active.pop();
    result
}

fn parse_angle_unit(file: &StepFile, id: u64) -> Result<AngleUnit, StepError> {
    let mut active = Vec::new();
    parse_angle_unit_inner(file, id, &mut active)
}

fn parse_angle_unit_inner(
    file: &StepFile,
    id: u64,
    active: &mut Vec<u64>,
) -> Result<AngleUnit, StepError> {
    if active.contains(&id) {
        return Err(StepError::invalid(format!(
            "cycle in plane-angle unit conversion through #{id}"
        ))
        .with_entity(id));
    }
    active.push(id);
    let result = (|| {
        let instance = lookup(file, id)?;
        if let Some(dimension) = unit_marker_dimension(instance)? {
            if dimension != UnitDimension::PlaneAngle {
                return Err(StepError::invalid(format!(
                    "unit #{id} is a {} unit, expected plane angle",
                    dimension.label()
                ))
                .with_entity(id));
            }
        }
        let si = find_record(instance, "SI_UNIT");
        let conversion = find_record(instance, "CONVERSION_BASED_UNIT");
        match (si, conversion) {
            (Some(si), None) => {
                let (prefix, name) = si_unit_parts(si, id)?;
                if !name.eq_ignore_ascii_case("RADIAN") {
                    return Err(StepError::invalid(format!(
                        "instance #{id} SI_UNIT .{name}. is not a plane-angle unit"
                    ))
                    .with_entity(id));
                }
                let factor = si_prefix_factor(prefix, id)?;
                let label = prefix.unwrap_or("");
                Ok(AngleUnit {
                    name: format!("{label}{}", name.to_ascii_uppercase()),
                    rad_per_unit: factor,
                })
            }
            (None, Some(conversion)) => {
                let (name, factor_ref) = conversion_based_parts(conversion, id)?;
                let (value, unit_ref, dimension) =
                    parse_measure_with_unit_any(file, factor_ref)?;
                if let Some(dimension) = dimension {
                    if dimension != UnitDimension::PlaneAngle {
                        return Err(StepError::invalid(format!(
                            "plane-angle conversion factor #{} is a {} measure, expected plane angle",
                            factor_ref,
                            dimension.label()
                        ))
                        .with_entity(factor_ref));
                    }
                }
                if !value.is_finite() || value <= 0.0 {
                    return Err(StepError::invalid(format!(
                        "plane-angle conversion factor #{} must be positive and finite, found {value}",
                        factor_ref
                    ))
                    .with_entity(factor_ref));
                }
                let base = parse_angle_unit_inner(file, unit_ref, active)?;
                let rad_per_unit = value * base.rad_per_unit;
                if !rad_per_unit.is_finite() || rad_per_unit <= 0.0 {
                    return Err(StepError::invalid(format!(
                        "instance #{id} produces an invalid plane-angle scale"
                    ))
                    .with_entity(id));
                }
                Ok(AngleUnit {
                    name: name.to_string(),
                    rad_per_unit,
                })
            }
            (Some(_), Some(_)) => Err(StepError::invalid(format!(
                "unit #{id} has both SI_UNIT and CONVERSION_BASED_UNIT"
            ))
            .with_entity(id)),
            (None, None) => Err(StepError::unsupported(
                instance,
                "plane-angle unit has neither SI_UNIT nor CONVERSION_BASED_UNIT",
            )),
        }
    })();
    active.pop();
    result
}

fn parse_uncertainty(file: &StepFile, id: u64) -> Result<f64, StepError> {
    let instance = lookup(file, id)?;
    let Some(record) = find_record(instance, "UNCERTAINTY_MEASURE_WITH_UNIT") else {
        return Err(StepError::unsupported(
            instance,
            "expected UNCERTAINTY_MEASURE_WITH_UNIT",
        ));
    };
    if record.parameters.len() < 2 {
        return Err(StepError::invalid(format!(
            "instance #{id} UNCERTAINTY_MEASURE_WITH_UNIT expects value and unit"
        ))
        .with_entity(id));
    }
    let (value, dimension) = resolve_measure_number(&record.parameters[0], Some(id))?;
    if let Some(dimension) = dimension {
        if dimension != UnitDimension::Length {
            return Err(StepError::invalid(format!(
                "uncertainty #{id} is a {} measure, expected length",
                dimension.label()
            ))
            .with_entity(id));
        }
    }
    if !value.is_finite() || value < 0.0 {
        return Err(StepError::invalid(format!(
            "uncertainty #{id} must be non-negative and finite, found {value}"
        ))
        .with_entity(id));
    }
    let unit_ref = resolve_reference(&record.parameters[1])
        .map_err(|error| error.with_entity(id))?;
    let unit = parse_length_unit(file, unit_ref)?;
    let uncertainty_mm = value * unit.mm_per_unit;
    if !uncertainty_mm.is_finite() || uncertainty_mm < 0.0 {
        return Err(StepError::invalid(format!(
            "uncertainty #{id} produces an invalid value in millimetres"
        ))
        .with_entity(id));
    }
    Ok(uncertainty_mm)
}

struct RawContext {
    id: u64,
    length: Option<LengthUnit>,
    angle: Option<AngleUnit>,
    uncertainty: Option<f64>,
}

fn reference_list_parameter<'a>(
    record: &'a Record,
    attribute: &str,
    context_id: u64,
) -> Result<&'a [Parameter], StepError> {
    let Some(first) = record.parameters.first() else {
        return Err(StepError::invalid(format!(
            "context #{context_id} {attribute} has no reference list"
        ))
        .with_entity(context_id));
    };
    match first {
        Parameter::List(items) => Ok(items.as_slice()),
        other => Err(StepError::invalid(format!(
            "context #{context_id} {attribute} expects a list, found {}",
            describe_parameter(other)
        ))
        .with_entity(context_id)),
    }
}

fn parse_contexts(file: &StepFile) -> Result<Vec<RawContext>, StepError> {
    let mut contexts = Vec::new();
    for instance in &file.instances {
        let unit_record = find_record(instance, "GLOBAL_UNIT_ASSIGNED_CONTEXT");
        let uncertainty_record = find_record(instance, "GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT");
        if unit_record.is_none() && uncertainty_record.is_none() {
            continue;
        }
        let mut context = RawContext {
            id: instance.id,
            length: None,
            angle: None,
            uncertainty: None,
        };
        if let Some(record) = unit_record {
            let references =
                reference_list_parameter(record, "GLOBAL_UNIT_ASSIGNED_CONTEXT", instance.id)?;
            for reference in references {
                let unit_id = resolve_reference(reference)
                    .map_err(|error| error.with_entity(instance.id))?;
                match classify_unit(file, unit_id)? {
                    UnitDimension::Length => {
                        if context.length.is_some() {
                            return Err(StepError::invalid(format!(
                                "context #{} assigns more than one length unit",
                                instance.id
                            ))
                            .with_entity(instance.id));
                        }
                        context.length = Some(parse_length_unit(file, unit_id)?);
                    }
                    UnitDimension::PlaneAngle => {
                        if context.angle.is_some() {
                            return Err(StepError::invalid(format!(
                                "context #{} assigns more than one plane-angle unit",
                                instance.id
                            ))
                            .with_entity(instance.id));
                        }
                        context.angle = Some(parse_angle_unit(file, unit_id)?);
                    }
                    UnitDimension::SolidAngle => {}
                }
            }
        }
        if let Some(record) = uncertainty_record {
            let references = reference_list_parameter(
                record,
                "GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT",
                instance.id,
            )?;
            for reference in references {
                let uncertainty_id = resolve_reference(reference)
                    .map_err(|error| error.with_entity(instance.id))?;
                let value = parse_uncertainty(file, uncertainty_id)?;
                context.uncertainty = Some(match context.uncertainty {
                    Some(previous) => previous.max(value),
                    None => value,
                });
            }
        }
        contexts.push(context);
    }
    Ok(contexts)
}

fn discover_global_units(
    file: &StepFile,
    contexts: &[RawContext],
) -> Result<(LengthUnit, AngleUnit, Option<f64>), StepError> {
    let mut length = contexts.iter().find_map(|context| context.length.clone());
    let mut angle = contexts.iter().find_map(|context| context.angle.clone());
    let mut uncertainty = contexts
        .iter()
        .filter_map(|context| context.uncertainty)
        .fold(None, |current: Option<f64>, value| {
            Some(match current {
                Some(previous) => previous.max(value),
                None => value,
            })
        });
    if length.is_none() || angle.is_none() {
        for instance in &file.instances {
            if !looks_like_unit(instance) {
                continue;
            }
            match classify_unit(file, instance.id)? {
                UnitDimension::Length if length.is_none() => {
                    length = Some(parse_length_unit(file, instance.id)?);
                }
                UnitDimension::PlaneAngle if angle.is_none() => {
                    angle = Some(parse_angle_unit(file, instance.id)?);
                }
                _ => {}
            }
        }
    }
    if uncertainty.is_none() {
        for instance in &file.instances {
            if find_record(instance, "UNCERTAINTY_MEASURE_WITH_UNIT").is_none() {
                continue;
            }
            let value = parse_uncertainty(file, instance.id)?;
            uncertainty = Some(match uncertainty {
                Some(previous) => previous.max(value),
                None => value,
            });
        }
    }
    let Some(length) = length else {
        return Err(StepError::new(
            STEP_INVALID_UNITS,
            "STEP file has no length unit (SI_UNIT or CONVERSION_BASED_UNIT)",
        ));
    };
    let Some(angle) = angle else {
        return Err(StepError::new(
            STEP_INVALID_UNITS,
            "STEP file has no plane-angle unit",
        ));
    };
    Ok((length, angle, uncertainty))
}

fn is_representation_record(name: &str) -> bool {
    if !(name == "REPRESENTATION" || name.ends_with("_REPRESENTATION")) {
        return false;
    }
    if name.contains("CONTEXT")
        || name.contains("ITEM")
        || name.contains("RELATIONSHIP")
        || name.contains("MAP")
        || name.ends_with("DEFINITION_REPRESENTATION")
    {
        return false;
    }
    true
}

fn find_context_reference(
    parameters: &[Parameter],
    context_ids: &HashSet<u64>,
) -> Option<u64> {
    fn visit(parameter: &Parameter, context_ids: &HashSet<u64>) -> Option<u64> {
        match parameter {
            Parameter::Reference(id) => context_ids.contains(id).then_some(*id),
            Parameter::List(items) => items.iter().find_map(|item| visit(item, context_ids)),
            Parameter::Typed { parameters, .. } => parameters
                .iter()
                .find_map(|item| visit(item, context_ids)),
            _ => None,
        }
    }
    parameters
        .iter()
        .find_map(|parameter| visit(parameter, context_ids))
}

fn representation_links(
    file: &StepFile,
    contexts: &[RawContext],
) -> HashMap<u64, Vec<u64>> {
    let context_ids: HashSet<u64> = contexts.iter().map(|context| context.id).collect();
    let mut links: HashMap<u64, Vec<u64>> = HashMap::new();
    for instance in &file.instances {
        if context_ids.contains(&instance.id) {
            continue;
        }
        let mut link = None;
        for record in instance_records(instance) {
            if !is_representation_record(&record.name) {
                continue;
            }
            if let Some(context_id) = find_context_reference(&record.parameters, &context_ids) {
                link = Some(context_id);
                break;
            }
        }
        if let Some(context_id) = link {
            let ids = links.entry(context_id).or_default();
            if !ids.contains(&instance.id) {
                ids.push(instance.id);
            }
        }
    }
    for ids in links.values_mut() {
        ids.sort_unstable();
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn exchange(schema: &str, data: &str) -> String {
        format!(
            "ISO-10303-21;\n\
HEADER;\n\
FILE_DESCRIPTION(('X1.2 units'),'2;1');\n\
FILE_NAME('plate.step','2026-01-01T00:00:00',(''),(''),'Cadpad','Cadpad','');\n\
FILE_SCHEMA(('{schema}'));\n\
ENDSEC;\n\
DATA;\n\
{data}\n\
ENDSEC;\n\
END-ISO-10303-21;\n"
        )
    }

    fn mm_units_data() -> &'static str {
        "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#4 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-07),#1,'distance_accuracy_value','confusion accuracy');\n\
#5 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#4)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('Context #1','3D') );\n\
#6 = SHAPE_REPRESENTATION('plate',(),#5);\n"
    }

    fn metadata_for(data: &str) -> StepMetadata {
        StepMetadata::parse(exchange("AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }", data))
            .expect("valid STEP units")
    }

    #[test]
    fn detects_ap203_ap214_ap242_and_unknown_schema() {
        let cases = [
            ("CONFIG_CONTROL_DESIGN", StepSchema::Ap203),
            (
                "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }",
                StepSchema::Ap214,
            ),
            (
                "AP242_MANAGED_MODEL_BASED_3D_ENGINEERING",
                StepSchema::Ap242,
            ),
            (
                "AP242_MANAGED_MODEL_BASED_3D_ENGINEERING_MIM_LF { 1 0 10303 242 1 0 0 }",
                StepSchema::Ap242,
            ),
            ("AP242", StepSchema::Ap242),
            (
                "SOME_FUTURE_SCHEMA",
                StepSchema::Unknown("SOME_FUTURE_SCHEMA".into()),
            ),
        ];
        for (schema, expected) in cases {
            let metadata = StepMetadata::parse(exchange(schema, mm_units_data()))
                .expect("metadata with known or explicit unknown schema");
            assert_eq!(metadata.schema, expected, "schema {schema}");
            if matches!(expected, StepSchema::Unknown(_)) {
                assert!(!metadata.schema.is_known());
            } else {
                assert!(metadata.schema.is_known());
            }
        }
    }

    #[test]
    fn plate_dimensions_agree_in_mm_metre_and_inch() {
        let mm = metadata_for(mm_units_data());

        let metre_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.) );\n\
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#4 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-10),#1,'distance_accuracy_value','confusion accuracy');\n\
#5 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#4)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('','') );\n\
#6 = SHAPE_REPRESENTATION('plate',(),#5);\n";
        let metre = metadata_for(metre_data);

        let inch_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#2 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#1);\n\
#3 = ( LENGTH_UNIT() NAMED_UNIT(*) CONVERSION_BASED_UNIT('INCH',#2) );\n\
#4 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#5 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#6 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-06),#3,'distance_accuracy_value','confusion accuracy');\n\
#7 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#6)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#3,#4,#5)) REPRESENTATION_CONTEXT('','') );\n\
#8 = SHAPE_REPRESENTATION('plate',(),#7);\n";
        let inch = metadata_for(inch_data);

        // 200 x 150 x 1 mm plate with two through holes of radius 5 mm:
        // volume = 30000 - 2 * pi * 5^2 * 1 = 30000 - 50*pi.
        let raw_mm = ([200.0, 150.0, 1.0], 5.0);
        let raw_m = ([0.2, 0.15, 0.001], 0.005);
        let raw_inch = ([200.0 / 25.4, 150.0 / 25.4, 1.0 / 25.4], 5.0 / 25.4);

        let converted_mm = mm.point_to_mm(raw_mm.0);
        let converted_m = metre.point_to_mm(raw_m.0);
        let converted_inch = inch.point_to_mm(raw_inch.0);
        for (converted, expected) in [
            (converted_mm, [200.0, 150.0, 1.0]),
            (converted_m, [200.0, 150.0, 1.0]),
            (converted_inch, [200.0, 150.0, 1.0]),
        ] {
            for axis in 0..3 {
                assert!((converted[axis] - expected[axis]).abs() < 1e-9);
            }
        }

        let analytic_volume = 30000.0 - 50.0 * PI;
        for (metadata, (point, radius)) in [
            (&mm, raw_mm),
            (&metre, raw_m),
            (&inch, raw_inch),
        ] {
            let [length, width, thickness] = metadata.point_to_mm(point);
            let radius = metadata.length_to_mm(radius);
            let volume = length * width * thickness
                - 2.0 * PI * radius * radius * thickness;
            assert!((volume - analytic_volume).abs() < 1e-9);
        }

        assert!((length_to_mm(100.0, &mm.length_unit) - 100.0).abs() < 1e-9);
        assert!((convert_length(100.0, &mm.length_unit, &metre.length_unit) - 0.1).abs() < 1e-12);
        assert!(
            (convert_length(100.0, &mm.length_unit, &inch.length_unit)
                - 3.937007874015748)
                .abs()
                < 1e-12
        );
        assert!((inch.length_to_mm(1.0) - 25.4).abs() < 1e-12);
    }

    #[test]
    fn conversion_based_units_chain_inch_and_foot() {
        let foot_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#2 = MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#1);\n\
#3 = ( LENGTH_UNIT() NAMED_UNIT(*) CONVERSION_BASED_UNIT('INCH',#2) );\n\
#4 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(12.),#3);\n\
#5 = ( CONVERSION_BASED_UNIT('FOOT',#4) LENGTH_UNIT() NAMED_UNIT(*) );\n\
#6 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#7 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#8 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#5,#6,#7)) REPRESENTATION_CONTEXT('','') );\n\
#9 = SHAPE_REPRESENTATION('foot',(),#8);\n";
        let metadata = metadata_for(foot_data);
        assert_eq!(metadata.length_unit.name, "FOOT");
        assert!((metadata.length_to_mm(1.0) - 304.8).abs() < 1e-12);
        assert!((metadata.length_to_mm(2.0) - 609.6).abs() < 1e-12);
    }

    #[test]
    fn degree_and_radian_contexts_agree_for_circle_trim_and_cone() {
        let radian = metadata_for(mm_units_data());

        let degree_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#3 = PLANE_ANGLE_MEASURE_WITH_UNIT(PLANE_ANGLE_MEASURE(0.017453292519943295),#2);\n\
#4 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() CONVERSION_BASED_UNIT('DEGREE',#3) );\n\
#5 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#6 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#4,#5)) REPRESENTATION_CONTEXT('','') );\n\
#7 = SHAPE_REPRESENTATION('disk',(),#6);\n";
        let degree = metadata_for(degree_data);

        assert_eq!(degree.angle_unit.name, "DEGREE");
        assert!((degree.angle_to_rad(90.0) - PI / 2.0).abs() < 1e-12);
        assert!((degree.angle_to_rad(180.0) - PI).abs() < 1e-12);

        // Circle trim parameter 270 degrees vs 3*pi/2 radians.
        let trim_degree = degree.angle_to_rad(270.0);
        let trim_radian = radian.angle_to_rad(1.5 * PI);
        assert!((trim_degree - trim_radian).abs() < 1e-12);

        // Cone half-angle 30 degrees vs pi/6 radians.
        let cone_degree = degree.angle_to_rad(30.0);
        let cone_radian = radian.angle_to_rad(PI / 6.0);
        assert!((cone_degree - cone_radian).abs() < 1e-12);
        assert!((cone_degree - PI / 6.0).abs() < 1e-12);

        assert!(
            (convert_angle(180.0, &degree.angle_unit, &radian.angle_unit) - PI).abs() < 1e-12
        );
        assert!(
            (convert_angle(PI, &radian.angle_unit, &degree.angle_unit) - 180.0).abs() < 1e-12
        );
    }

    #[test]
    fn uncertainty_converts_per_representation_and_global() {
        let data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#4 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#1);\n\
#5 = ( LENGTH_UNIT() NAMED_UNIT(*) CONVERSION_BASED_UNIT('INCH',#4) );\n\
#10 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(0.005),#1,'distance_accuracy_value','confusion accuracy');\n\
#11 = UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(0.001),#5,'distance_accuracy_value','confusion accuracy');\n\
#20 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#10)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('mm','') );\n\
#21 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#11)) GLOBAL_UNIT_ASSIGNED_CONTEXT((#5,#2,#3)) REPRESENTATION_CONTEXT('inch','') );\n\
#30 = SHAPE_REPRESENTATION('mm-part',(),#20);\n\
#31 = SHAPE_REPRESENTATION('inch-part',(),#21);\n";
        let metadata = metadata_for(data);

        assert_eq!(metadata.schema, StepSchema::Ap214);
        assert!((metadata.length_unit.mm_per_unit - 1.0).abs() < 1e-12);
        assert_eq!(metadata.uncertainty_mm(), Some(0.0254));
        assert!((metadata.uncertainty_mm.unwrap() - 0.0254).abs() < 1e-12);

        let mm = metadata.representation_units(30).expect("mm representation");
        assert_eq!(mm.context_id, 20);
        assert_eq!(mm.representation_ids, vec![30]);
        assert_eq!(mm.uncertainty_mm(), Some(0.005));
        assert!((mm.length_to_mm(10.0) - 10.0).abs() < 1e-12);

        let inch = metadata.representation_units(31).expect("inch representation");
        assert_eq!(inch.context_id, 21);
        assert_eq!(inch.representation_ids, vec![31]);
        assert!((inch.uncertainty_mm().unwrap() - 0.0254).abs() < 1e-12);
        assert!((inch.length_to_mm(1.0) - 25.4).abs() < 1e-12);

        assert_eq!(metadata.context_units(20).map(|u| u.context_id), Some(20));
        assert_eq!(metadata.uncertainty_mm_for(30), Some(0.005));
        assert_eq!(metadata.uncertainty_mm_for(31), Some(0.0254));
        assert!((metadata.length_to_mm_for(31, 2.0) - 50.8).abs() < 1e-12);
    }

    #[test]
    fn reports_syntax_unsupported_invalid_and_dangling_errors() {
        let syntax = parse_metadata(b"not a step file").expect_err("syntax error");
        assert_eq!(syntax.code, STEP_SYNTAX);
        assert!(syntax.line.is_some());
        assert!(syntax.column.is_some());

        let dangling_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#4 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('','') );\n\
#5 = SHAPE_REPRESENTATION('dangling',(),#99);\n";
        let dangling = StepMetadata::parse(exchange(
            "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }",
            dangling_data,
        ))
        .expect_err("dangling reference");
        assert_eq!(dangling.code, STEP_DANGLING_REFERENCE);

        let unsupported_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) CUSTOM_UNIT(1.) );\n\
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#4 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('','') );\n\
#5 = SHAPE_REPRESENTATION('unsupported',(),#4);\n";
        let unsupported = StepMetadata::parse(exchange(
            "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }",
            unsupported_data,
        ))
        .expect_err("unsupported unit entity");
        assert_eq!(unsupported.code, STEP_UNSUPPORTED_ENTITY);
        assert_eq!(unsupported.entity, Some(1));
        assert!(unsupported.message.contains("CUSTOM_UNIT"));

        let unknown_prefix_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.WIDGET.,.METRE.) );\n\
#2 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#3 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#4 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#1,#2,#3)) REPRESENTATION_CONTEXT('','') );\n\
#5 = SHAPE_REPRESENTATION('prefix',(),#4);\n";
        let invalid_prefix = StepMetadata::parse(exchange(
            "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }",
            unknown_prefix_data,
        ))
        .expect_err("unknown SI prefix");
        assert_eq!(invalid_prefix.code, STEP_INVALID_UNITS);
        assert_eq!(invalid_prefix.entity, Some(1));
        assert!(invalid_prefix.message.contains("WIDGET"));

        let negative_factor_data = "#1 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#2 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(-25.4),#1);\n\
#3 = ( LENGTH_UNIT() NAMED_UNIT(*) CONVERSION_BASED_UNIT('INCH',#2) );\n\
#4 = ( NAMED_UNIT(*) PLANE_ANGLE_UNIT() SI_UNIT($,.RADIAN.) );\n\
#5 = ( NAMED_UNIT(*) SI_UNIT($,.STERADIAN.) SOLID_ANGLE_UNIT() );\n\
#6 = ( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#3,#4,#5)) REPRESENTATION_CONTEXT('','') );\n\
#7 = SHAPE_REPRESENTATION('factor',(),#6);\n";
        let invalid_factor = StepMetadata::parse(exchange(
            "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }",
            negative_factor_data,
        ))
        .expect_err("negative conversion factor");
        assert_eq!(invalid_factor.code, STEP_INVALID_UNITS);
        assert_eq!(invalid_factor.entity, Some(2));

        let missing_units =
            StepMetadata::parse(exchange("AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }", ""))
                .expect_err("missing units");
        assert_eq!(missing_units.code, STEP_INVALID_UNITS);
        assert!(missing_units.message.contains("length unit"));
    }

    #[test]
    fn resolves_typed_references_enumerations_and_complex_records() {
        let data = "#1 = CARTESIAN_POINT('',(1.,2.,3.));\n\
#2 = ( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
#3 = LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#2);\n\
#4 = ( CONVERSION_BASED_UNIT('INCH',#3) LENGTH_UNIT() NAMED_UNIT(*) );\n";
        let file = step::parse(exchange("AP214", data).as_bytes()).expect("parsed");
        let point = file.instance(1).expect("#1");
        assert!(find_record(point, "LENGTH_UNIT").is_none());

        let si_instance = file.instance(2).expect("#2");
        let length_marker = find_record(si_instance, "length_unit").expect("length marker");
        assert_eq!(length_marker.name, "LENGTH_UNIT");
        let si = find_record(si_instance, "SI_UNIT").expect("SI_UNIT");
        assert_eq!(
            resolve_enumeration(&si.parameters[0]).expect("prefix"),
            "MILLI"
        );
        assert_eq!(
            resolve_enumeration(&si.parameters[1]).expect("unit"),
            "METRE"
        );

        let measure = file.instance(3).expect("#3");
        let measure_record = &instance_records(measure)[0];
        let typed = &measure_record.parameters[0];
        let (name, parameters) = unwrap_typed(typed).expect("typed LENGTH_MEASURE");
        assert_eq!(name, "LENGTH_MEASURE");
        assert_eq!(parameters.len(), 1);
        assert_eq!(resolve_number(typed).expect("number"), 25.4);
        assert_eq!(
            resolve_reference(&measure_record.parameters[1]).expect("unit ref"),
            2
        );

        let conversion_instance = file.instance(4).expect("#4");
        let conversion = find_record(conversion_instance, "CONVERSION_BASED_UNIT")
            .expect("complex conversion record");
        assert_eq!(
            resolve_string(&conversion.parameters[0]).expect("name"),
            "INCH"
        );
        assert_eq!(
            resolve_reference(&conversion.parameters[1]).expect("factor"),
            3
        );

        let nested = Parameter::Typed {
            name: "OUTER".into(),
            parameters: vec![Parameter::Typed {
                name: "LENGTH_MEASURE".into(),
                parameters: vec![Parameter::Number(2.5)],
            }],
        };
        assert_eq!(resolve_number(&nested).expect("nested typed number"), 2.5);
        let wrapped_enum = Parameter::Typed {
            name: "PREFIX".into(),
            parameters: vec![Parameter::Enumeration("CENTI".into())],
        };
        assert_eq!(
            resolve_enumeration(&wrapped_enum).expect("typed enum"),
            "CENTI"
        );
        assert_eq!(
            resolve_reference(&Parameter::Typed {
                name: "UNIT".into(),
                parameters: vec![Parameter::Reference(7)],
            })
            .expect("typed reference"),
            7
        );
        assert_eq!(
            resolve_string(&Parameter::Typed {
                name: "LABEL".into(),
                parameters: vec![Parameter::String("DEGREE".into())],
            })
            .expect("typed string"),
            "DEGREE"
        );
    }
}
