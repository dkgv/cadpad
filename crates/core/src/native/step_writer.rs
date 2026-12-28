//! Pure-Rust deterministic ISO 10303-21 (STEP Part 21) writer skeleton (X2.1).
//!
//! The writer owns no I/O, no system clock and no OCCT dependency. Callers
//! supply the revision timestamp in [`StepHeader`], build a [`StepModel`] from
//! typed entity helpers, and receive canonical Part 21 UTF-8 text.
//!
//! Determinism rules:
//!
//! - Instance ids are assigned from a post-order, dependency-first traversal
//!   of the model roots. References inside a record are visited in parameter
//!   order, so insertion order of independent entities does not affect bytes.
//! - Reals use the shortest round-trip decimal representation with an explicit
//!   decimal point, an uppercase `E` exponent and no plus sign. Non-finite
//!   values are rejected.
//! - Strings are single-quoted with doubled quotes; backslash is escaped as
//!   `\\`, ASCII controls use `\X\hh`, and all other Unicode characters use
//!   `\X2\...\X0\` UTF-16 escapes.
//! - The header schema is frozen to AP214
//!   ([`FILE_SCHEMA_AP214`]) unless a caller explicitly overrides it.
//!
//! The resulting bytes parse back with [`super::step::parse`].

use std::fmt::{self, Write as _};

/// Frozen AP214 schema string used by the reference export path.
pub const FILE_SCHEMA_AP214: &str = "AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }";

/// Implementation level written into `FILE_DESCRIPTION`.
pub const IMPLEMENTATION_LEVEL: &str = "2;1";

/// Default file name in `FILE_NAME`.
pub const DEFAULT_FILE_NAME: &str = "model.step";

/// A numeric value is not finite and cannot be represented in Part 21.
pub const STEP_WRITE_INVALID_NUMBER: &str = "STEP_WRITE_INVALID_NUMBER";
/// A header field is missing or malformed.
pub const STEP_WRITE_INVALID_HEADER: &str = "STEP_WRITE_INVALID_HEADER";
/// The caller-supplied revision timestamp is not ISO 8601.
pub const STEP_WRITE_INVALID_TIMESTAMP: &str = "STEP_WRITE_INVALID_TIMESTAMP";
/// An entity type, typed parameter or enumeration name is not an identifier.
pub const STEP_WRITE_INVALID_IDENTIFIER: &str = "STEP_WRITE_INVALID_IDENTIFIER";
/// A box primitive has non-finite or non-positive extents.
pub const STEP_WRITE_INVALID_GEOMETRY: &str = "STEP_WRITE_INVALID_GEOMETRY";
/// A root or parameter references an entity outside the model.
pub const STEP_WRITE_DANGLING_REFERENCE: &str = "STEP_WRITE_DANGLING_REFERENCE";
/// Model references contain a cycle.
pub const STEP_WRITE_REFERENCE_CYCLE: &str = "STEP_WRITE_REFERENCE_CYCLE";

/// Failure while building canonical STEP output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepWriteError {
    pub code: &'static str,
    pub message: String,
}

impl StepWriteError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for StepWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for StepWriteError {}

/// Part 21 HEADER fields. The timestamp is always supplied by the caller
/// (typically the revision/commit time); this module never reads the clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepHeader {
    pub description: Vec<String>,
    pub implementation_level: String,
    pub file_name: String,
    pub timestamp: String,
    pub authors: Vec<String>,
    pub organizations: Vec<String>,
    pub preprocessor_version: String,
    pub originating_system: String,
    pub authorization: String,
    pub schema: String,
}

impl StepHeader {
    /// Header with caller-supplied revision timestamp and deterministic
    /// defaults for all other fields.
    pub fn new(timestamp: impl Into<String>) -> Self {
        Self {
            description: vec!["Cadpad model".to_string()],
            implementation_level: IMPLEMENTATION_LEVEL.to_string(),
            file_name: DEFAULT_FILE_NAME.to_string(),
            timestamp: timestamp.into(),
            authors: vec!["Cadpad".to_string()],
            organizations: vec!["Cadpad".to_string()],
            preprocessor_version: format!("Cadpad {}", env!("CARGO_PKG_VERSION")),
            originating_system: "Cadpad".to_string(),
            authorization: String::new(),
            schema: FILE_SCHEMA_AP214.to_string(),
        }
    }

    pub fn with_file_name(mut self, file_name: impl Into<String>) -> Self {
        self.file_name = file_name.into();
        self
    }

    pub fn with_schema(mut self, schema: impl Into<String>) -> Self {
        self.schema = schema.into();
        self
    }

    pub fn validate(&self) -> Result<(), StepWriteError> {
        if self.file_name.is_empty() {
            return Err(StepWriteError::new(
                STEP_WRITE_INVALID_HEADER,
                "FILE_NAME requires a non-empty file name",
            ));
        }
        if self.implementation_level.is_empty() {
            return Err(StepWriteError::new(
                STEP_WRITE_INVALID_HEADER,
                "FILE_DESCRIPTION requires a non-empty implementation level",
            ));
        }
        if self.schema.is_empty() {
            return Err(StepWriteError::new(
                STEP_WRITE_INVALID_HEADER,
                "FILE_SCHEMA requires a non-empty schema name",
            ));
        }
        validate_timestamp(&self.timestamp)
    }
}

/// Validate the caller-supplied `FILE_NAME` timestamp as an ISO 8601 date-time
/// (`YYYY-MM-DDTHH:MM:SS`), optionally followed by fractional seconds and a
/// `Z` or `±HH:MM` timezone offset.
pub fn validate_timestamp(timestamp: &str) -> Result<(), StepWriteError> {
    fn invalid(timestamp: &str) -> StepWriteError {
        StepWriteError::new(
            STEP_WRITE_INVALID_TIMESTAMP,
            format!(
                "invalid STEP timestamp {timestamp:?}: expected YYYY-MM-DDTHH:MM:SS with optional fraction and timezone"
            ),
        )
    }

    fn digits(bytes: &[u8], start: usize, count: usize) -> Option<u32> {
        let end = start.checked_add(count)?;
        let slice = bytes.get(start..end)?;
        let mut value = 0u32;
        for &byte in slice {
            if !byte.is_ascii_digit() {
                return None;
            }
            value = value * 10 + u32::from(byte - b'0');
        }
        Some(value)
    }

    let bytes = timestamp.as_bytes();
    if !timestamp.is_ascii() || bytes.len() < 19 {
        return Err(invalid(timestamp));
    }
    let year = digits(bytes, 0, 4).ok_or_else(|| invalid(timestamp))?;
    if bytes[4] != b'-' {
        return Err(invalid(timestamp));
    }
    let month = digits(bytes, 5, 2).ok_or_else(|| invalid(timestamp))?;
    if bytes[7] != b'-' {
        return Err(invalid(timestamp));
    }
    let day = digits(bytes, 8, 2).ok_or_else(|| invalid(timestamp))?;
    if bytes[10] != b'T' {
        return Err(invalid(timestamp));
    }
    let hour = digits(bytes, 11, 2).ok_or_else(|| invalid(timestamp))?;
    if bytes[13] != b':' {
        return Err(invalid(timestamp));
    }
    let minute = digits(bytes, 14, 2).ok_or_else(|| invalid(timestamp))?;
    if bytes[16] != b':' {
        return Err(invalid(timestamp));
    }
    let second = digits(bytes, 17, 2).ok_or_else(|| invalid(timestamp))?;

    if !(1..=12).contains(&month) {
        return Err(invalid(timestamp));
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(invalid(timestamp)),
    };
    if day == 0 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        return Err(invalid(timestamp));
    }

    let mut index = 19;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return Err(invalid(timestamp));
        }
    }
    match bytes.get(index) {
        None => {}
        Some(b'Z') => index += 1,
        Some(b'+') | Some(b'-') => {
            index += 1;
            let tz_hour = digits(bytes, index, 2).ok_or_else(|| invalid(timestamp))?;
            index += 2;
            if bytes.get(index) != Some(&b':') {
                return Err(invalid(timestamp));
            }
            index += 1;
            let tz_minute = digits(bytes, index, 2).ok_or_else(|| invalid(timestamp))?;
            index += 2;
            if tz_hour > 23 || tz_minute > 59 {
                return Err(invalid(timestamp));
            }
        }
        Some(_) => return Err(invalid(timestamp)),
    }
    if index != bytes.len() {
        return Err(invalid(timestamp));
    }
    Ok(())
}

/// Format an `f64` as a canonical Part 21 real using the shortest round-trip
/// decimal representation. The output always contains a decimal point and uses
/// an uppercase `E` without a leading `+` in the exponent.
pub fn format_real(value: f64) -> Result<String, StepWriteError> {
    if !value.is_finite() {
        return Err(StepWriteError::new(
            STEP_WRITE_INVALID_NUMBER,
            format!("non-finite real {value:?} cannot be written to STEP"),
        ));
    }
    let text = format!("{value:?}");
    let mut out = String::with_capacity(text.len() + 4);
    if let Some(index) = text.find(|ch| ch == 'e' || ch == 'E') {
        let (mantissa, exponent) = text.split_at(index);
        out.push_str(mantissa);
        if !mantissa.contains('.') {
            out.push_str(".0");
        }
        out.push('E');
        out.push_str(&exponent[1..]);
    } else {
        out.push_str(&text);
        if !text.contains('.') {
            out.push_str(".0");
        }
    }
    Ok(out)
}

/// Quote and escape a Part 21 string deterministically.
pub fn format_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        match ch {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(ch),
            ch if (ch as u32) <= 0x7f => {
                out.push_str("\\X\\");
                let _ = write!(&mut out, "{:02X}", ch as u32);
            }
            ch => {
                out.push_str("\\X2\\");
                let mut units = [0u16; 2];
                for unit in ch.encode_utf16(&mut units) {
                    let _ = write!(&mut out, "{:04X}", unit);
                }
                out.push_str("\\X0\\");
            }
        }
    }
    out.push('\'');
    out
}

/// Identifier of an entity stored in a [`StepModel`]. Export instance numbers
/// are assigned from traversal order and are not equal to this index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntityId(usize);

impl EntityId {
    pub fn index(self) -> usize {
        self.0
    }
}

/// A Part 21 parameter value.
#[derive(Clone, Debug, PartialEq)]
pub enum StepValue {
    Integer(i64),
    Real(f64),
    String(String),
    Enumeration(String),
    Ref(EntityId),
    List(Vec<StepValue>),
    Typed {
        name: String,
        parameters: Vec<StepValue>,
    },
    Omitted,
    Derived,
}

/// One DATA entity record before instance numbering.
#[derive(Clone, Debug, PartialEq)]
pub struct StepRecord {
    pub name: String,
    pub parameters: Vec<StepValue>,
}

/// Either a single entity record or a Part 21 complex entity `( A(...) B(...) )`.
#[derive(Clone, Debug, PartialEq)]
enum StepEntity {
    Simple(StepRecord),
    Complex(Vec<StepRecord>),
}

/// A deterministic STEP model graph with typed geometry/topology helpers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StepModel {
    records: Vec<StepEntity>,
    roots: Vec<EntityId>,
}

impl StepModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn roots(&self) -> &[EntityId] {
        &self.roots
    }

    pub fn set_roots(&mut self, roots: impl IntoIterator<Item = EntityId>) {
        self.roots = roots.into_iter().collect();
    }

    pub fn clear_roots(&mut self) {
        self.roots.clear();
    }

    pub fn add_root(&mut self, root: EntityId) {
        self.roots.push(root);
    }

    /// Add a generic entity record. The name is checked and uppercased when
    /// the model is written.
    pub fn add_entity(&mut self, name: &str, parameters: Vec<StepValue>) -> EntityId {
        let id = EntityId(self.records.len());
        self.records.push(StepEntity::Simple(StepRecord {
            name: name.to_string(),
            parameters,
        }));
        id
    }

    /// Add a Part 21 complex entity `( TYPE_A(...) TYPE_B(...) )`.
    pub fn add_complex_entity(&mut self, parts: Vec<(&str, Vec<StepValue>)>) -> EntityId {
        let id = EntityId(self.records.len());
        let records = parts
            .into_iter()
            .map(|(name, parameters)| StepRecord {
                name: name.to_string(),
                parameters,
            })
            .collect();
        self.records.push(StepEntity::Complex(records));
        id
    }

    pub fn add_cartesian_point(&mut self, name: &str, coordinates: [f64; 3]) -> EntityId {
        self.add_entity(
            "CARTESIAN_POINT",
            vec![string(name), coordinate_list(coordinates)],
        )
    }

    pub fn add_direction(&mut self, name: &str, ratios: [f64; 3]) -> EntityId {
        self.add_entity("DIRECTION", vec![string(name), coordinate_list(ratios)])
    }

    pub fn add_vector(&mut self, name: &str, direction: EntityId, magnitude: f64) -> EntityId {
        self.add_entity(
            "VECTOR",
            vec![string(name), reference(direction), StepValue::Real(magnitude)],
        )
    }

    pub fn add_axis2_placement_3d(
        &mut self,
        name: &str,
        location: EntityId,
        axis: Option<EntityId>,
        ref_direction: Option<EntityId>,
    ) -> EntityId {
        self.add_entity(
            "AXIS2_PLACEMENT_3D",
            vec![
                string(name),
                reference(location),
                optional_reference(axis),
                optional_reference(ref_direction),
            ],
        )
    }

    pub fn add_plane(&mut self, name: &str, placement: EntityId) -> EntityId {
        self.add_entity("PLANE", vec![string(name), reference(placement)])
    }

    pub fn add_cylindrical_surface(
        &mut self,
        name: &str,
        placement: EntityId,
        radius: f64,
    ) -> EntityId {
        self.add_entity(
            "CYLINDRICAL_SURFACE",
            vec![string(name), reference(placement), StepValue::Real(radius)],
        )
    }

    pub fn add_line(&mut self, name: &str, point: EntityId, vector: EntityId) -> EntityId {
        self.add_entity(
            "LINE",
            vec![string(name), reference(point), reference(vector)],
        )
    }

    pub fn add_circle(&mut self, name: &str, placement: EntityId, radius: f64) -> EntityId {
        self.add_entity(
            "CIRCLE",
            vec![string(name), reference(placement), StepValue::Real(radius)],
        )
    }

    pub fn add_vertex_point(&mut self, name: &str, point: EntityId) -> EntityId {
        self.add_entity("VERTEX_POINT", vec![string(name), reference(point)])
    }

    pub fn add_edge_curve(
        &mut self,
        name: &str,
        edge_geometry: EntityId,
        same_sense: bool,
        edge_start: EntityId,
        edge_end: EntityId,
    ) -> EntityId {
        self.add_entity(
            "EDGE_CURVE",
            vec![
                string(name),
                reference(edge_start),
                reference(edge_end),
                reference(edge_geometry),
                boolean(same_sense),
            ],
        )
    }

    pub fn add_oriented_edge(
        &mut self,
        name: &str,
        edge_element: EntityId,
        orientation: bool,
    ) -> EntityId {
        self.add_entity(
            "ORIENTED_EDGE",
            vec![
                string(name),
                StepValue::Derived,
                StepValue::Derived,
                reference(edge_element),
                boolean(orientation),
            ],
        )
    }

    pub fn add_edge_loop(&mut self, name: &str, edges: &[EntityId]) -> EntityId {
        self.add_entity("EDGE_LOOP", vec![string(name), reference_list(edges)])
    }

    pub fn add_face_bound(&mut self, name: &str, bound: EntityId, orientation: bool) -> EntityId {
        self.add_entity(
            "FACE_BOUND",
            vec![string(name), reference(bound), boolean(orientation)],
        )
    }

    pub fn add_face_outer_bound(
        &mut self,
        name: &str,
        bound: EntityId,
        orientation: bool,
    ) -> EntityId {
        self.add_entity(
            "FACE_OUTER_BOUND",
            vec![string(name), reference(bound), boolean(orientation)],
        )
    }

    pub fn add_advanced_face(
        &mut self,
        name: &str,
        bounds: &[EntityId],
        face_geometry: EntityId,
        same_sense: bool,
    ) -> EntityId {
        self.add_entity(
            "ADVANCED_FACE",
            vec![
                string(name),
                reference_list(bounds),
                reference(face_geometry),
                boolean(same_sense),
            ],
        )
    }

    pub fn add_closed_shell(&mut self, name: &str, faces: &[EntityId]) -> EntityId {
        self.add_entity("CLOSED_SHELL", vec![string(name), reference_list(faces)])
    }

    pub fn add_manifold_solid_brep(&mut self, name: &str, outer: EntityId) -> EntityId {
        self.add_entity(
            "MANIFOLD_SOLID_BREP",
            vec![string(name), reference(outer)],
        )
    }

    /// Add a closed, outward-oriented rectangular solid and register it as a
    /// root. The box shares its vertices and edge curves across faces; the
    /// resulting topology is a closed shell of six `ADVANCED_FACE` bounds.
    pub fn add_box_solid(
        &mut self,
        name: &str,
        min: [f64; 3],
        max: [f64; 3],
    ) -> Result<EntityId, StepWriteError> {
        for axis in 0..3 {
            let extent = max[axis] - min[axis];
            if !min[axis].is_finite()
                || !max[axis].is_finite()
                || !extent.is_finite()
                || extent <= 0.0
            {
                return Err(StepWriteError::new(
                    STEP_WRITE_INVALID_GEOMETRY,
                    "box requires finite min < max on every axis",
                ));
            }
        }

        let [x0, y0, z0] = min;
        let [x1, y1, z1] = max;
        let corners = [
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y1, z0],
            [x0, y1, z0],
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y1, z1],
            [x0, y1, z1],
        ];

        let mut corner_points = Vec::with_capacity(8);
        let mut vertices = Vec::with_capacity(8);
        for &corner in &corners {
            let point = self.add_cartesian_point("", corner);
            let vertex = self.add_vertex_point("", point);
            corner_points.push(point);
            vertices.push(vertex);
        }

        let edge_pairs: [(usize, usize); 12] = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ];
        let mut edges = Vec::with_capacity(12);
        let mut edge_directions = Vec::with_capacity(12);
        for (start_index, end_index) in edge_pairs {
            let start = corners[start_index];
            let end = corners[end_index];
            let delta = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
            let (direction, magnitude) = normalize_with_magnitude(delta).ok_or_else(|| {
                StepWriteError::new(
                    STEP_WRITE_INVALID_GEOMETRY,
                    "box edge has zero or non-finite direction",
                )
            })?;
            let direction_id = self.add_direction("", direction);
            let vector_id = self.add_vector("", direction_id, magnitude);
            let line_id = self.add_line("", corner_points[start_index], vector_id);
            let edge_id = self.add_edge_curve(
                "",
                line_id,
                true,
                vertices[start_index],
                vertices[end_index],
            );
            edges.push(edge_id);
            edge_directions.push(direction_id);
        }

        // (outward normal, loop edges [(edge index, orientation)], plane point vertex)
        let face_specs: [([f64; 3], [(usize, bool); 4], usize); 6] = [
            ([-1.0, 0.0, 0.0], [(8, true), (7, false), (11, false), (3, true)], 0),
            ([1.0, 0.0, 0.0], [(1, true), (10, true), (5, false), (9, false)], 1),
            ([0.0, -1.0, 0.0], [(0, true), (9, true), (4, false), (8, false)], 0),
            ([0.0, 1.0, 0.0], [(11, true), (6, false), (10, false), (2, true)], 3),
            ([0.0, 0.0, -1.0], [(3, false), (2, false), (1, false), (0, false)], 0),
            ([0.0, 0.0, 1.0], [(4, true), (5, true), (6, true), (7, true)], 4),
        ];

        let mut faces = Vec::with_capacity(6);
        for (normal, loop_edges, point_vertex) in face_specs {
            let mut oriented_edges = Vec::with_capacity(4);
            for (edge_index, orientation) in loop_edges {
                oriented_edges.push(self.add_oriented_edge("", edges[edge_index], orientation));
            }
            let edge_loop = self.add_edge_loop("", &oriented_edges);
            let bound = self.add_face_bound("", edge_loop, true);
            let normal_direction = self.add_direction("", normal);
            let ref_direction = edge_directions[loop_edges[0].0];
            let placement = self.add_axis2_placement_3d(
                "",
                corner_points[point_vertex],
                Some(normal_direction),
                Some(ref_direction),
            );
            let plane = self.add_plane("", placement);
            faces.push(self.add_advanced_face("", &[bound], plane, true));
        }

        let shell = self.add_closed_shell("", &faces);
        let solid = self.add_manifold_solid_brep(name, shell);
        self.add_root(solid);
        Ok(solid)
    }

    /// Emit the complete exchange structure with canonical numbering.
    ///
    /// Roots are visited in order; when no roots were registered, every entity
    /// is visited in insertion order. Each entity is numbered after all
    /// entities it references, visiting references in parameter order.
    pub fn write(&self, header: &StepHeader) -> Result<String, StepWriteError> {
        header.validate()?;
        let order = self.traversal_order()?;
        let mut numbers = vec![0u64; self.records.len()];
        for (position, id) in order.iter().enumerate() {
            numbers[id.index()] = position as u64 + 1;
        }

        let mut out = String::new();
        write_header(&mut out, header);
        for (position, id) in order.iter().enumerate() {
            let _ = write!(&mut out, "#{} = ", position + 1);
            write_entity(&mut out, &self.records[id.index()], &numbers)?;
            out.push_str(";\n");
        }
        out.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
        Ok(out)
    }

    fn traversal_order(&self) -> Result<Vec<EntityId>, StepWriteError> {
        enum Frame {
            Enter(EntityId),
            Exit(EntityId),
        }

        let roots: Vec<EntityId> = if self.roots.is_empty() {
            (0..self.records.len()).map(EntityId).collect()
        } else {
            self.roots.clone()
        };

        let count = self.records.len();
        // 0 = unseen, 1 = on the active path, 2 = emitted.
        let mut state = vec![0u8; count];
        let mut order = Vec::with_capacity(count);
        let mut stack = Vec::new();
        for &root in roots.iter().rev() {
            if root.index() >= count {
                return Err(StepWriteError::new(
                    STEP_WRITE_DANGLING_REFERENCE,
                    format!("root entity #{} is outside the model", root.index()),
                ));
            }
            stack.push(Frame::Enter(root));
        }

        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Exit(id) => {
                    if state[id.index()] == 1 {
                        state[id.index()] = 2;
                        order.push(id);
                    }
                }
                Frame::Enter(id) => {
                    match state[id.index()] {
                        2 => continue,
                        1 => {
                            return Err(StepWriteError::new(
                                STEP_WRITE_REFERENCE_CYCLE,
                                format!("reference cycle through entity #{}", id.index()),
                            ));
                        }
                        _ => {}
                    }
                    state[id.index()] = 1;
                    stack.push(Frame::Exit(id));
                    let mut refs = Vec::new();
                    match &self.records[id.index()] {
                        StepEntity::Simple(record) => {
                            for parameter in &record.parameters {
                                collect_references(parameter, &mut refs);
                            }
                        }
                        StepEntity::Complex(records) => {
                            for record in records {
                                for parameter in &record.parameters {
                                    collect_references(parameter, &mut refs);
                                }
                            }
                        }
                    }
                    for &target in refs.iter().rev() {
                        if target.index() >= count {
                            return Err(StepWriteError::new(
                                STEP_WRITE_DANGLING_REFERENCE,
                                format!(
                                    "entity #{} references #{} outside the model",
                                    id.index(),
                                    target.index()
                                ),
                            ));
                        }
                        stack.push(Frame::Enter(target));
                    }
                }
            }
        }
        Ok(order)
    }
}

/// Emit a model using the caller-supplied header.
pub fn write_step(model: &StepModel, header: &StepHeader) -> Result<String, StepWriteError> {
    model.write(header)
}

fn string(value: &str) -> StepValue {
    StepValue::String(value.to_string())
}

fn reference(id: EntityId) -> StepValue {
    StepValue::Ref(id)
}

fn optional_reference(id: Option<EntityId>) -> StepValue {
    match id {
        Some(id) => StepValue::Ref(id),
        None => StepValue::Omitted,
    }
}

fn boolean(value: bool) -> StepValue {
    StepValue::Enumeration(if value { "T" } else { "F" }.to_string())
}

fn coordinate_list(values: [f64; 3]) -> StepValue {
    StepValue::List(
        values
            .into_iter()
            .map(StepValue::Real)
            .collect::<Vec<_>>(),
    )
}

fn reference_list(ids: &[EntityId]) -> StepValue {
    StepValue::List(ids.iter().copied().map(StepValue::Ref).collect())
}

fn normalize_with_magnitude(delta: [f64; 3]) -> Option<([f64; 3], f64)> {
    let scale = delta[0]
        .abs()
        .max(delta[1].abs())
        .max(delta[2].abs());
    if scale == 0.0 || !scale.is_finite() {
        return None;
    }
    let scaled = [delta[0] / scale, delta[1] / scale, delta[2] / scale];
    let norm = (scaled[0] * scaled[0] + scaled[1] * scaled[1] + scaled[2] * scaled[2]).sqrt();
    if norm == 0.0 || !norm.is_finite() {
        return None;
    }
    let direction = [
        scaled[0] / norm,
        scaled[1] / norm,
        scaled[2] / norm,
    ];
    let magnitude = scale * norm;
    let magnitude = if magnitude.is_finite() && magnitude > 0.0 {
        magnitude
    } else {
        1.0
    };
    Some((direction, magnitude))
}

fn collect_references(value: &StepValue, out: &mut Vec<EntityId>) {
    match value {
        StepValue::Ref(id) => out.push(*id),
        StepValue::List(items) => {
            for item in items {
                collect_references(item, out);
            }
        }
        StepValue::Typed { parameters, .. } => {
            for parameter in parameters {
                collect_references(parameter, out);
            }
        }
        StepValue::Integer(_)
        | StepValue::Real(_)
        | StepValue::String(_)
        | StepValue::Enumeration(_)
        | StepValue::Omitted
        | StepValue::Derived => {}
    }
}

fn write_header(out: &mut String, header: &StepHeader) {
    out.push_str("ISO-10303-21;\nHEADER;\n");
    out.push_str("FILE_DESCRIPTION((");
    for (index, description) in header.description.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format_string(description));
    }
    out.push_str("),");
    out.push_str(&format_string(&header.implementation_level));
    out.push_str(");\n");

    out.push_str("FILE_NAME(");
    out.push_str(&format_string(&header.file_name));
    out.push(',');
    out.push_str(&format_string(&header.timestamp));
    out.push(',');
    write_string_list(out, &header.authors);
    out.push(',');
    write_string_list(out, &header.organizations);
    out.push(',');
    out.push_str(&format_string(&header.preprocessor_version));
    out.push(',');
    out.push_str(&format_string(&header.originating_system));
    out.push(',');
    out.push_str(&format_string(&header.authorization));
    out.push_str(");\n");

    out.push_str("FILE_SCHEMA((");
    out.push_str(&format_string(&header.schema));
    out.push_str("));\n");
    out.push_str("ENDSEC;\nDATA;\n");
}

fn write_string_list(out: &mut String, values: &[String]) {
    out.push('(');
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format_string(value));
    }
    out.push(')');
}

fn write_entity(
    out: &mut String,
    entity: &StepEntity,
    numbers: &[u64],
) -> Result<(), StepWriteError> {
    match entity {
        StepEntity::Simple(record) => write_record(out, record, numbers),
        StepEntity::Complex(records) => {
            out.push_str("( ");
            for (index, record) in records.iter().enumerate() {
                if index > 0 {
                    out.push(' ');
                }
                write_record(out, record, numbers)?;
            }
            out.push_str(" )");
            Ok(())
        }
    }
}

fn write_record(
    out: &mut String,
    record: &StepRecord,
    numbers: &[u64],
) -> Result<(), StepWriteError> {
    let name = canonical_identifier(&record.name, "entity type")?;
    out.push_str(&name);
    write_parameters(out, &record.parameters, numbers)
}

fn write_parameters(
    out: &mut String,
    parameters: &[StepValue],
    numbers: &[u64],
) -> Result<(), StepWriteError> {
    out.push('(');
    for (index, parameter) in parameters.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_value(out, parameter, numbers)?;
    }
    out.push(')');
    Ok(())
}

fn write_value(
    out: &mut String,
    value: &StepValue,
    numbers: &[u64],
) -> Result<(), StepWriteError> {
    match value {
        StepValue::Integer(number) => {
            let _ = write!(out, "{number}");
        }
        StepValue::Real(number) => out.push_str(&format_real(*number)?),
        StepValue::String(text) => out.push_str(&format_string(text)),
        StepValue::Enumeration(name) => {
            let name = canonical_identifier(name, "enumeration")?;
            out.push('.');
            out.push_str(&name);
            out.push('.');
        }
        StepValue::Ref(id) => {
            let slot = id.index();
            let number = numbers.get(slot).copied().unwrap_or(0);
            if number == 0 {
                return Err(StepWriteError::new(
                    STEP_WRITE_DANGLING_REFERENCE,
                    format!("entity #{} is not part of the exported traversal", slot),
                ));
            }
            let _ = write!(out, "#{number}");
        }
        StepValue::List(items) => {
            out.push('(');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item, numbers)?;
            }
            out.push(')');
        }
        StepValue::Typed { name, parameters } => {
            let name = canonical_identifier(name, "typed parameter")?;
            out.push_str(&name);
            write_parameters(out, parameters, numbers)?;
        }
        StepValue::Omitted => out.push('$'),
        StepValue::Derived => out.push('*'),
    }
    Ok(())
}

fn canonical_identifier(name: &str, kind: &str) -> Result<String, StepWriteError> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(StepWriteError::new(
            STEP_WRITE_INVALID_IDENTIFIER,
            format!("{kind} name cannot be empty"),
        ));
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return Err(StepWriteError::new(
            STEP_WRITE_INVALID_IDENTIFIER,
            format!("invalid {kind} name {name:?}"),
        ));
    }
    Ok(name.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::step::{self, Entity, Parameter};
    use std::collections::BTreeMap;

    fn fixed_header() -> StepHeader {
        StepHeader::new("2026-12-15T22:42:00")
            .with_file_name("plate.step")
            .with_schema(FILE_SCHEMA_AP214)
    }

    #[test]
    fn three_exports_are_byte_identical() {
        let mut model = StepModel::new();
        model
            .add_box_solid("plate", [0.0, 0.0, 0.0], [100.0, 60.0, 5.0])
            .expect("valid box");
        let header = fixed_header();

        let first = model.write(&header).expect("write");
        let second = model.write(&header).expect("write");
        let third = write_step(&model, &header).expect("write");
        assert_eq!(first.as_bytes(), second.as_bytes());
        assert_eq!(first.as_bytes(), third.as_bytes());
        assert!(first.ends_with("END-ISO-10303-21;\n"));
    }

    #[test]
    fn traversal_order_is_independent_of_insertion_order() {
        let mut first = StepModel::new();
        let one = first.add_cartesian_point("one", [1.0, 0.0, 0.0]);
        let two = first.add_cartesian_point("two", [2.0, 0.0, 0.0]);
        let pair = first.add_entity("PAIR", vec![reference(one), reference(two)]);
        first.add_root(pair);

        let mut second = StepModel::new();
        let two_id = second.add_cartesian_point("two", [2.0, 0.0, 0.0]);
        let one_id = second.add_cartesian_point("one", [1.0, 0.0, 0.0]);
        let pair_id = second.add_entity("PAIR", vec![reference(one_id), reference(two_id)]);
        second.add_root(pair_id);

        let header = fixed_header();
        assert_eq!(
            first.write(&header).expect("write first"),
            second.write(&header).expect("write second")
        );
    }

    #[test]
    fn timestamp_comes_from_the_header_and_is_validated() {
        let model = StepModel::new();
        let timestamp = "2026-12-15T22:42:00+00:00";
        let text = model
            .write(&StepHeader::new(timestamp).with_file_name("plate.step"))
            .expect("write");
        let parsed = step::parse(text.as_bytes()).expect("parse");
        let file_name = parsed.header.entity("FILE_NAME").expect("FILE_NAME");
        assert_eq!(
            file_name.parameters[0],
            Parameter::String("plate.step".into())
        );
        assert_eq!(file_name.parameters[1], Parameter::String(timestamp.into()));

        let other = model
            .write(&StepHeader::new("2026-12-15T22:42:01").with_file_name("plate.step"))
            .expect("write");
        assert_ne!(text, other);

        for valid in [
            "2026-01-01T00:00:00",
            "2024-02-29T23:59:59Z",
            "2026-12-15T22:42:00.123456789-05:30",
        ] {
            validate_timestamp(valid).expect("valid timestamp");
        }
        for invalid in [
            "",
            "2026-01-01",
            "2026-01-01 00:00:00",
            "2026-13-01T00:00:00",
            "2026-02-30T00:00:00",
            "2025-02-29T00:00:00",
            "2026-01-01T24:00:00",
            "2026-01-01T00:00:00+25:00",
            "2026-01-01T00:00:00.",
            "2026-01-01T00:00:00Ztrailing",
        ] {
            let error = validate_timestamp(invalid).expect_err("invalid timestamp");
            assert_eq!(error.code, STEP_WRITE_INVALID_TIMESTAMP);
        }

        let error = model
            .write(&StepHeader::new("not-a-timestamp"))
            .expect_err("invalid header timestamp");
        assert_eq!(error.code, STEP_WRITE_INVALID_TIMESTAMP);
    }

    #[test]
    fn floats_use_shortest_round_trip_part21_reals() {
        assert_eq!(format_real(0.0).unwrap(), "0.0");
        assert_eq!(format_real(-0.0).unwrap(), "-0.0");
        assert_eq!(format_real(1.0).unwrap(), "1.0");
        assert_eq!(format_real(0.1).unwrap(), "0.1");
        assert_eq!(format_real(1e-7).unwrap(), "1.0E-7");
        assert_eq!(format_real(1e16).unwrap(), "1.0E16");

        let values = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.1,
            1.0 / 3.0,
            1e-7,
            1e-5,
            1e16,
            1e20,
            123456789.125,
            2.2250738585072014e-308,
            f64::MIN_POSITIVE,
            f64::MAX,
            5e-324,
        ];
        let mut model = StepModel::new();
        for &value in &values {
            model.add_cartesian_point("", [value, -value, value]);
        }
        let text = model.write(&fixed_header()).expect("write");
        let parsed = step::parse(text.as_bytes()).expect("parse");
        assert_eq!(parsed.len(), values.len());
        for (instance, &value) in parsed.instances.iter().zip(values.iter()) {
            let Entity::Simple(record) = &instance.entity else {
                panic!("expected simple CARTESIAN_POINT");
            };
            let Parameter::List(coordinates) = &record.parameters[1] else {
                panic!("expected coordinate list");
            };
            let Parameter::Number(parsed_x) = coordinates[0] else {
                panic!("expected real x");
            };
            let Parameter::Number(parsed_y) = coordinates[1] else {
                panic!("expected real y");
            };
            assert_eq!(parsed_x.to_bits(), value.to_bits(), "x for {value:?}");
            assert_eq!(parsed_y.to_bits(), (-value).to_bits(), "y for {value:?}");
        }

        for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let error = format_real(non_finite).expect_err("non-finite real");
            assert_eq!(error.code, STEP_WRITE_INVALID_NUMBER);
        }
    }

    #[test]
    fn strings_escape_deterministically_and_round_trip() {
        assert_eq!(format_string("O'Brien"), "'O''Brien'");
        assert_eq!(format_string("a\\b"), "'a\\\\b'");
        assert_eq!(format_string("\n"), "'\\X\\0A'");
        assert_eq!(format_string("é"), "'\\X2\\00E9\\X0\\'");

        let samples = [
            "",
            "plain",
            "O'Brien",
            "two''quotes",
            "back\\slash",
            "line\nbreak",
            "tab\tand\u{7f}",
            "café",
            "模型",
            "emoji 🚀",
            "null\0byte",
        ];
        let mut model = StepModel::new();
        for (index, sample) in samples.iter().enumerate() {
            model.add_cartesian_point(sample, [index as f64, 0.0, 0.0]);
        }
        let mut header = fixed_header();
        header.description = vec!["Cadpad café 🚀".into()];
        let text = model.write(&header).expect("write");

        let parsed = step::parse(text.as_bytes()).expect("parse escaped strings");
        let description = parsed.header.entity("FILE_DESCRIPTION").expect("description");
        let Parameter::List(descriptions) = &description.parameters[0] else {
            panic!("expected description list");
        };
        assert_eq!(
            descriptions[0],
            Parameter::String("Cadpad café 🚀".into())
        );
        for (instance, sample) in parsed.instances.iter().zip(samples.iter()) {
            let Entity::Simple(record) = &instance.entity else {
                panic!("expected simple entity");
            };
            assert_eq!(record.parameters[0], Parameter::String((*sample).into()));
        }
    }

    #[test]
    fn box_model_parses_with_expected_entity_counts() {
        let mut model = StepModel::new();
        let solid = model
            .add_box_solid("plate", [0.0, 0.0, 0.0], [100.0, 60.0, 5.0])
            .expect("valid box");
        assert_eq!(model.roots(), &[solid]);

        let text = model.write(&fixed_header()).expect("write");
        let parsed = step::parse(text.as_bytes()).expect("parse box");

        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for (index, instance) in parsed.instances.iter().enumerate() {
            assert_eq!(instance.id, index as u64 + 1);
            let Entity::Simple(record) = &instance.entity else {
                panic!("expected simple entity");
            };
            *counts.entry(record.name.clone()).or_default() += 1;
        }
        let expected = BTreeMap::from([
            ("ADVANCED_FACE".to_string(), 6),
            ("AXIS2_PLACEMENT_3D".to_string(), 6),
            ("CARTESIAN_POINT".to_string(), 8),
            ("CLOSED_SHELL".to_string(), 1),
            ("DIRECTION".to_string(), 18),
            ("EDGE_CURVE".to_string(), 12),
            ("EDGE_LOOP".to_string(), 6),
            ("FACE_BOUND".to_string(), 6),
            ("LINE".to_string(), 12),
            ("MANIFOLD_SOLID_BREP".to_string(), 1),
            ("ORIENTED_EDGE".to_string(), 24),
            ("PLANE".to_string(), 6),
            ("VECTOR".to_string(), 12),
            ("VERTEX_POINT".to_string(), 8),
        ]);
        assert_eq!(counts, expected);
        assert_eq!(parsed.len(), 126);

        let last = parsed
            .instance(126)
            .and_then(|instance| match &instance.entity {
                Entity::Simple(record) => Some(record),
                _ => None,
            })
            .expect("root solid last");
        assert_eq!(last.name, "MANIFOLD_SOLID_BREP");
        assert_eq!(last.parameters[0], Parameter::String("plate".into()));
    }

    #[test]
    fn typed_surface_helpers_parse_back() {
        let mut model = StepModel::new();
        let point = model.add_cartesian_point("origin", [1.0, 2.0, 3.0]);
        let axis = model.add_direction("axis", [0.0, 0.0, 1.0]);
        let placement = model.add_axis2_placement_3d("placement", point, Some(axis), None);
        let plane = model.add_plane("plane", placement);
        let cylinder = model.add_cylindrical_surface("cylinder", placement, 5.0);
        model.set_roots([plane, cylinder]);

        let text = model.write(&fixed_header()).expect("write");
        let parsed = step::parse(text.as_bytes()).expect("parse helpers");
        assert_eq!(parsed.len(), 5);

        let cylinder_record = match &parsed.instance(5).expect("cylinder").entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(cylinder_record.name, "CYLINDRICAL_SURFACE");
        assert_eq!(
            cylinder_record.parameters[0],
            Parameter::String("cylinder".into())
        );
        assert_eq!(cylinder_record.parameters[2], Parameter::Number(5.0));

        let placement_record = match &parsed.instance(3).expect("placement").entity {
            Entity::Simple(record) => record,
            _ => panic!("expected simple entity"),
        };
        assert_eq!(placement_record.name, "AXIS2_PLACEMENT_3D");
        assert_eq!(placement_record.parameters[3], Parameter::Omitted);
    }

    #[test]
    fn rejects_invalid_identifiers_and_dangling_references() {
        let mut model = StepModel::new();
        model.add_entity("bad name", Vec::new());
        let error = model.write(&fixed_header()).expect_err("invalid name");
        assert_eq!(error.code, STEP_WRITE_INVALID_IDENTIFIER);

        let mut model = StepModel::new();
        let point = model.add_cartesian_point("", [0.0, 0.0, 0.0]);
        model.add_root(point);
        model.add_root(point);
        let text = model.write(&fixed_header()).expect("duplicate roots dedup");
        let parsed = step::parse(text.as_bytes()).expect("parse");
        assert_eq!(parsed.len(), 1);

        let mut model = StepModel::new();
        model.add_entity("PAIR", vec![StepValue::Ref(EntityId(99))]);
        let error = model.write(&fixed_header()).expect_err("dangling reference");
        assert_eq!(error.code, STEP_WRITE_DANGLING_REFERENCE);

        let mut model = StepModel::new();
        model.add_entity("SELF", vec![StepValue::Ref(EntityId(0))]);
        let error = model.write(&fixed_header()).expect_err("cycle");
        assert_eq!(error.code, STEP_WRITE_REFERENCE_CYCLE);
    }

    #[test]
    fn edge_curve_and_complex_entity_follow_iso_10303_42() {
        let mut model = StepModel::new();
        let p0 = model.add_cartesian_point("", [0.0, 0.0, 0.0]);
        let p1 = model.add_cartesian_point("", [10.0, 0.0, 0.0]);
        let v0 = model.add_vertex_point("", p0);
        let v1 = model.add_vertex_point("", p1);
        let dir = model.add_direction("", [1.0, 0.0, 0.0]);
        let vec = model.add_vector("", dir, 10.0);
        let line = model.add_line("", p0, vec);
        let edge = model.add_edge_curve("e", line, true, v0, v1);
        let complex = model.add_complex_entity(vec![
            ("GEOMETRIC_REPRESENTATION_CONTEXT", vec![StepValue::Integer(3)]),
            ("REPRESENTATION_CONTEXT", vec![string("c"), string("3D")]),
        ]);
        model.set_roots([edge, complex]);

        let text = model.write(&fixed_header()).expect("write");
        let parsed = step::parse(text.as_bytes()).expect("parse");

        let edge_inst = parsed
            .instances
            .iter()
            .find_map(|inst| match &inst.entity {
                Entity::Simple(rec) if rec.name == "EDGE_CURVE" => Some(rec),
                _ => None,
            })
            .expect("EDGE_CURVE present");
        assert_eq!(edge_inst.parameters.len(), 5);
        assert_eq!(edge_inst.parameters[0], Parameter::String("e".into()));
        // ISO 10303-42: (name, edge_start, edge_end, edge_geometry, same_sense)
        let start_ref = match edge_inst.parameters[1] {
            Parameter::Reference(id) => id,
            ref other => panic!("expected vertex ref at arg 2, got {other:?}"),
        };
        let end_ref = match edge_inst.parameters[2] {
            Parameter::Reference(id) => id,
            ref other => panic!("expected vertex ref at arg 3, got {other:?}"),
        };
        let curve_ref = match edge_inst.parameters[3] {
            Parameter::Reference(id) => id,
            ref other => panic!("expected curve ref at arg 4, got {other:?}"),
        };
        assert_eq!(edge_inst.parameters[4], Parameter::Enumeration("T".into()));
        assert!(matches!(
            &parsed.instance(start_ref).unwrap().entity,
            Entity::Simple(r) if r.name == "VERTEX_POINT"
        ));
        assert!(matches!(
            &parsed.instance(end_ref).unwrap().entity,
            Entity::Simple(r) if r.name == "VERTEX_POINT"
        ));
        assert!(matches!(
            &parsed.instance(curve_ref).unwrap().entity,
            Entity::Simple(r) if r.name == "LINE"
        ));

        assert!(
            text.contains("( GEOMETRIC_REPRESENTATION_CONTEXT(3) REPRESENTATION_CONTEXT('c','3D') );"),
            "expected Part 21 complex entity with integer parameter, got:\n{text}"
        );
    }
}
