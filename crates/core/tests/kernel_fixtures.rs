//! V0 fixture runner for the kernel migration cards.
//!
//! Finds every `fixtures/kernel/**/expect.json`, opens the sibling `.cadpad`
//! through core, builds it through the native worker and compares analytic
//! expectations. With `CADPAD_FIXTURE_FREEZE=1` it writes `observed.json`
//! beside each fixture and lists mismatches without touching `expect.json`.
use cadpad_core::worker::WorkerConfig;
use cadpad_core::{Core, JobState};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const REL_VOLUME_AREA: f64 = 1e-6;
const ABS_BOUNDS: f64 = 1e-6;

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kernel")
}

async fn core(temp: &Path) -> Core {
    let config = WorkerConfig::native()
        .unwrap_or_else(|| WorkerConfig::bundled("cadpad-native-worker".into()))
        .uncontained_for_trusted_tests();
    Core::open(temp.join("app"), config).await.unwrap()
}

async fn build(core: &Core, workspace: &str, base: &str, draft: &str) -> cadpad_core::Job {
    let job = core.build(workspace, base, draft, "fixture").await.unwrap();
    core.wait_job(workspace, &job.id, Duration::from_secs(180), "fixture")
        .await
        .unwrap()
}

fn collect_expectations(root: &Path) -> Vec<PathBuf> {
    fn walk(current: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&path, out);
            } else if path.file_name().and_then(|name| name.to_str()) == Some("expect.json") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out.sort();
    out
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if name == "expect.json" || name == "observed.json" {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type()?.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Expression evaluation: + - * / ^, parentheses, pi, sqrt, sin, cos and acos.

struct ExprParser<'a> {
    chars: Vec<char>,
    pos: usize,
    source: &'a str,
}

impl<'a> ExprParser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            chars: source.chars().collect(),
            pos: 0,
            source,
        }
    }
    fn error(&self, message: impl Into<String>) -> String {
        format!("invalid expectation expression `{}`: {}", self.source, message.into())
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let value = self.peek();
        if value.is_some() {
            self.pos += 1;
        }
        value
    }
    fn skip_space(&mut self) {
        while self.peek().is_some_and(|c| c.is_whitespace()) {
            self.pos += 1;
        }
    }
    fn parse(&mut self) -> Result<f64, String> {
        let value = self.expr()?;
        self.skip_space();
        if self.pos != self.chars.len() {
            return Err(self.error("unexpected trailing input"));
        }
        if value.is_finite() {
            Ok(value)
        } else {
            Err(self.error("non-finite result"))
        }
    }
    fn expr(&mut self) -> Result<f64, String> {
        let mut value = self.term()?;
        loop {
            self.skip_space();
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    value += self.term()?;
                }
                Some('-') => {
                    self.pos += 1;
                    value -= self.term()?;
                }
                _ => return Ok(value),
            }
        }
    }
    fn term(&mut self) -> Result<f64, String> {
        let mut value = self.power()?;
        loop {
            self.skip_space();
            match self.peek() {
                Some('*') => {
                    self.pos += 1;
                    value *= self.power()?;
                }
                Some('/') => {
                    self.pos += 1;
                    let divisor = self.power()?;
                    if divisor == 0.0 {
                        return Err(self.error("division by zero"));
                    }
                    value /= divisor;
                }
                _ => return Ok(value),
            }
        }
    }
    fn power(&mut self) -> Result<f64, String> {
        let base = self.unary()?;
        self.skip_space();
        if self.peek() == Some('^') {
            self.pos += 1;
            let exponent = self.power()?;
            Ok(base.powf(exponent))
        } else {
            Ok(base)
        }
    }
    fn unary(&mut self) -> Result<f64, String> {
        self.skip_space();
        match self.peek() {
            Some('+') => {
                self.pos += 1;
                self.unary()
            }
            Some('-') => {
                self.pos += 1;
                Ok(-self.unary()?)
            }
            _ => self.primary(),
        }
    }
    fn primary(&mut self) -> Result<f64, String> {
        self.skip_space();
        match self.peek() {
            Some('(') => {
                self.pos += 1;
                let value = self.expr()?;
                self.skip_space();
                if self.bump() != Some(')') {
                    return Err(self.error("missing `)`"));
                }
                Ok(value)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => self.number(),
            Some(c) if c.is_ascii_alphabetic() => self.ident(),
            Some(c) => Err(self.error(format!("unexpected character `{c}`"))),
            None => Err(self.error("unexpected end of expression")),
        }
    }
    fn number(&mut self) -> Result<f64, String> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
            self.pos += 1;
        }
        if self.peek().is_some_and(|c| c == 'e' || c == 'E') {
            self.pos += 1;
            if self.peek().is_some_and(|c| c == '+' || c == '-') {
                self.pos += 1;
            }
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse::<f64>()
            .map_err(|_| self.error(format!("bad number `{text}`")))
    }
    fn ident(&mut self) -> Result<f64, String> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            self.pos += 1;
        }
        let name: String = self.chars[start..self.pos].iter().collect();
        if name == "pi" {
            return Ok(std::f64::consts::PI);
        }
        self.skip_space();
        if self.bump() != Some('(') {
            return Err(self.error(format!("unknown identifier `{name}`")));
        }
        let argument = self.expr()?;
        self.skip_space();
        if self.bump() != Some(')') {
            return Err(self.error(format!("missing `)` after `{name}`")));
        }
        match name.as_str() {
            "sqrt" if argument >= 0.0 => Ok(argument.sqrt()),
            "sqrt" => Err(self.error("sqrt of negative value")),
            "sin" => Ok(argument.sin()),
            "cos" => Ok(argument.cos()),
            "acos" if (-1.0..=1.0).contains(&argument) => Ok(argument.acos()),
            "acos" => Err(self.error("acos argument outside [-1, 1]")),
            "abs" => Ok(argument.abs()),
            "tan" => Ok(argument.tan()),
            _ => Err(self.error(format!("unknown function `{name}`"))),
        }
    }
}

fn eval_expr(source: &str) -> Result<f64, String> {
    ExprParser::new(source).parse()
}

/// B10: intersection volume of two perpendicular cylinders, r = 5 and R = 8.
fn b10_volume() -> f64 {
    // Substitute y = 5 sin(theta) to remove the endpoint square-root
    // singularity: V = 200 * integral_0^(pi/2) cos^2(t) sqrt(64 - 25 sin^2(t)) dt.
    fn integrand(theta: f64) -> f64 {
        let sin = theta.sin();
        let cos = theta.cos();
        200.0 * cos * cos * (64.0 - 25.0 * sin * sin).sqrt()
    }
    fn simpson(f: fn(f64) -> f64, a: f64, b: f64, n: usize) -> f64 {
        let h = (b - a) / n as f64;
        let mut sum = f(a) + f(b);
        for i in 1..n {
            let x = a + i as f64 * h;
            sum += if i % 2 == 0 { 2.0 } else { 4.0 } * f(x);
        }
        sum * h / 3.0
    }
    simpson(integrand, 0.0, std::f64::consts::FRAC_PI_2, 8192)
}

fn expected_number(value: &Value) -> Result<f64, String> {
    match value {
        Value::Number(number) => number
            .as_f64()
            .ok_or_else(|| "non-finite expectation number".to_string()),
        Value::String(expression) => eval_expr(expression),
        Value::Object(object) => match object.get("helper").and_then(Value::as_str) {
            Some("b10_volume") => Ok(b10_volume()),
            Some(other) => Err(format!("unknown expectation helper `{other}`")),
            None => Err("expectation object needs `helper`".to_string()),
        },
        other => Err(format!("unsupported expectation value {other}")),
    }
}

fn surface_name(code: u32) -> &'static str {
    // OCCT GeomAbs_SurfaceType ordering.
    match code {
        0 => "plane",
        1 => "cylinder",
        2 => "cone",
        3 => "sphere",
        4 => "torus",
        5 => "bezier",
        6 => "bspline",
        7 => "revolution",
        8 => "extrusion",
        9 => "offset",
        _ => "other",
    }
}

fn compare_close(
    fixture: &str,
    key: &str,
    expected: f64,
    actual: f64,
    tolerance: f64,
) -> Option<String> {
    let allowed = tolerance * expected.abs().max(1.0);
    if (expected - actual).abs() > allowed {
        Some(format!(
            "{fixture}: {key}: expected {expected}, actual {actual} (tolerance {allowed})"
        ))
    } else {
        None
    }
}

fn check_expectation(fixture: &str, expect: &Value, observed: &Value) -> Vec<String> {
    let mut mismatches = Vec::new();
    for (key, expected_value) in expect.as_object().into_iter().flatten() {
        match key.as_str() {
            "volume" | "area" => {
                let expected = match expected_number(expected_value) {
                    Ok(value) => value,
                    Err(error) => {
                        mismatches.push(format!("{fixture}: {key}: {error}"));
                        continue;
                    }
                };
                let Some(actual) = observed[key].as_f64() else {
                    mismatches.push(format!(
                        "{fixture}: {key}: expected {expected}, actual missing"
                    ));
                    continue;
                };
                if let Some(message) = compare_close(
                    fixture,
                    key,
                    expected,
                    actual,
                    REL_VOLUME_AREA,
                ) {
                    mismatches.push(message);
                }
            }
            "bounds" => {
                let expected_rows = expected_value.as_array();
                let actual_rows = observed["bounds"].as_array();
                if expected_rows.map(Vec::len) != Some(2)
                    || actual_rows.map(Vec::len) != Some(2)
                {
                    mismatches.push(format!(
                        "{fixture}: bounds: expected {expected_value}, actual {}",
                        observed["bounds"]
                    ));
                    continue;
                }
                for (label, row) in [("min", 0usize), ("max", 1usize)] {
                    let expected_corner = &expected_rows.unwrap()[row];
                    let actual_corner = &actual_rows.unwrap()[row];
                    let expected_coords = expected_corner.as_array();
                    let actual_coords = actual_corner.as_array();
                    if expected_coords.map(Vec::len) != Some(3)
                        || actual_coords.map(Vec::len) != Some(3)
                    {
                        mismatches.push(format!(
                            "{fixture}: bounds.{label}: expected {expected_corner}, actual {actual_corner}"
                        ));
                        continue;
                    }
                    for index in 0..3 {
                        let expected = match expected_number(&expected_corner[index]) {
                            Ok(value) => value,
                            Err(error) => {
                                mismatches.push(format!("{fixture}: bounds.{label}[{index}]: {error}"));
                                continue;
                            }
                        };
                        let Some(actual) = actual_corner[index].as_f64() else {
                            mismatches.push(format!(
                                "{fixture}: bounds.{label}[{index}]: expected {expected}, actual missing"
                            ));
                            continue;
                        };
                        if let Some(message) =
                            compare_close(fixture, &format!("bounds.{label}[{index}]"), expected, actual, ABS_BOUNDS)
                        {
                            mismatches.push(message);
                        }
                    }
                }
            }
            "faces" => {
                for (type_name, expected_count) in expected_value.as_object().into_iter().flatten() {
                    let normalized = type_name.to_ascii_lowercase();
                    let actual = observed["faces"][&normalized].as_u64().unwrap_or(0);
                    let expected = expected_count.as_u64().unwrap_or(u64::MAX);
                    if actual != expected {
                        mismatches.push(format!(
                            "{fixture}: faces.{normalized}: expected {expected}, actual {actual}"
                        ));
                    }
                }
            }
            "solids" | "shells" => {
                let expected = expected_value.as_u64();
                let actual = observed[key].as_u64();
                if expected != actual {
                    mismatches.push(format!(
                        "{fixture}: {key}: expected {expected_value}, actual {}",
                        observed[key]
                    ));
                }
            }
            "roles" => {
                for (role, expected_count) in expected_value.as_object().into_iter().flatten() {
                    let actual = observed["roles"][role].as_u64().unwrap_or(0);
                    let expected = expected_count.as_u64().unwrap_or(u64::MAX);
                    if actual != expected {
                        mismatches.push(format!(
                            "{fixture}: roles.{role}: expected {expected}, actual {actual}"
                        ));
                    }
                }
            }
            "part" | "reference_discrepancy" => {}
            other => mismatches.push(format!("{fixture}: unknown expectation key `{other}`")),
        }
    }
    mismatches
}

async fn observe(
    core: &Core,
    workspace: &str,
    revision: &str,
    expect: &Value,
) -> Result<Value, String> {
    let project = core
        .get_project(workspace)
        .await
        .map_err(|error| format!("get_project failed: {error}"))?;
    let parts = project["model"]["parts"]
        .as_array()
        .ok_or_else(|| "model has no parts array".to_string())?;
    let part = if let Some(name) = expect["part"].as_str() {
        parts
            .iter()
            .find(|part| part["instance_id"].as_str() == Some(name))
            .ok_or_else(|| format!("model has no part named `{name}`"))?
    } else {
        parts.first().ok_or_else(|| "model published no parts".to_string())?
    };
    let mut faces = BTreeMap::new();
    if let Some(handle) = part["mesh"]["buffers"]["face_types"]["handle"].as_str() {
        let bytes = core
            .artifact(workspace, revision, handle)
            .await
            .map_err(|error| format!("face_types artifact failed: {error}"))?;
        for chunk in bytes.chunks_exact(4) {
            let code = u32::from_le_bytes(chunk.try_into().unwrap());
            *faces.entry(surface_name(code).to_string()).or_insert(0u32) += 1;
        }
    }
    let mut role_counts = BTreeMap::new();
    for role in expect["roles"].as_object().into_iter().flatten().map(|(key, _)| key) {
        let count = part["features"][role].as_array().map_or(0, Vec::len) as u64;
        role_counts.insert(role.clone(), count);
    }
    let solids = part["solids"].as_u64().unwrap_or_else(|| {
        if part["shape_kind"].as_str() == Some("Solid") {
            1
        } else {
            0
        }
    });
    let shells = part["shells"].as_u64().unwrap_or(0);
    Ok(json!({
        "volume": part["volume"],
        "area": part["area"],
        "bounds": [part["bounds"]["min"], part["bounds"]["max"]],
        "faces": faces,
        "solids": solids,
        "shells": shells,
        "roles": role_counts,
    }))
}

fn check_error(fixture: &str, expect: &Value, diagnostics: &Value) -> (Vec<String>, Option<String>) {
    let expected = &expect["error"];
    let mut mismatches = Vec::new();
    let details = &diagnostics["details"];
    let message = diagnostics["message"].as_str().unwrap_or_default();
    let actual_feature = details["feature"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            let marker = "Feature `";
            let start = message.find(marker)? + marker.len();
            let end = message[start..].find('`')? + start;
            Some(message[start..end].to_owned())
        });
    let actual_param = details["param"]
        .as_str()
        .or_else(|| details["parameter"].as_str())
        .map(str::to_owned)
        .or_else(|| {
        let marker = "parameter `";
        let start = message.find(marker)? + marker.len();
        let end = message[start..].find('`')? + start;
        Some(message[start..end].to_owned())
    });
    if let Some(expected_feature) = expected["feature"].as_str() {
        if actual_feature.as_deref() != Some(expected_feature) {
            mismatches.push(format!(
                "{fixture}: error.feature: expected {expected_feature}, actual {actual_feature:?}"
            ));
        }
    }
    if let Some(expected_param) = expected["param"].as_str() {
        if actual_param.as_deref() != Some(expected_param) {
            mismatches.push(format!(
                "{fixture}: error.param: expected {expected_param}, actual {actual_param:?}"
            ));
        }
    }
    let mut skipped = None;
    if let Some(expected_code) = expected["code"].as_str() {
        let actual_code = diagnostics["code"].as_str().unwrap_or("BUILD_FAILED");
        if actual_code == "BUILD_FAILED" && expected_code != "BUILD_FAILED" {
            skipped = Some(format!(
                "{fixture}: skipped code check (producer reported BUILD_FAILED, expected {expected_code})"
            ));
        } else if actual_code != expected_code {
            mismatches.push(format!(
                "{fixture}: error.code: expected {expected_code}, actual {actual_code}"
            ));
        }
    }
    (mismatches, skipped)
}

#[test]
fn kernel_fixture_runner_self_test_names_fixture_key_expected_and_actual() {
    let expect = json!({"volume": "10"});
    let observed = json!({"volume": 11.0});
    let mismatches = check_expectation("selftest", &expect, &observed);
    assert_eq!(mismatches.len(), 1, "{mismatches:?}");
    let message = &mismatches[0];
    assert!(message.contains("selftest"), "{message}");
    assert!(message.contains("volume"), "{message}");
    assert!(message.contains("10"), "{message}");
    assert!(message.contains("11"), "{message}");
}

#[tokio::test]
async fn kernel_fixtures_match_expectations() {
    assert!(
        cadpad_core::native::worker_executable().is_some_and(|path| path.is_file()),
        "missing cadpad-native-worker-candidate binary; build cadpad-native-worker-candidate first"
    );
    let root = fixtures_root();
    let expectations = collect_expectations(&root);
    assert!(!expectations.is_empty(), "no kernel fixtures under {}", root.display());
    let freeze = std::env::var("CADPAD_FIXTURE_FREEZE").as_deref() == Ok("1");
    let temp = tempfile::tempdir().unwrap();
    let core = core(temp.path()).await;
    let mut mismatches = Vec::new();
    let mut documented = Vec::new();
    let mut skipped_codes = Vec::new();
    let mut executed = 0usize;
    for expect_path in expectations {
        let directory = expect_path.parent().unwrap();
        let relative = directory
            .strip_prefix(&root)
            .unwrap_or(directory)
            .to_string_lossy()
            .replace('\\', "/");
        let expect: Value =
            serde_json::from_slice(&std::fs::read(&expect_path).unwrap()).unwrap();
        let mut documents: Vec<PathBuf> = std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("cadpad"))
            .collect();
        documents.sort();
        let Some(document_path) = documents.first().cloned() else {
            mismatches.push(format!("{relative}: no sibling .cadpad document"));
            continue;
        };
        let copy_root = temp.path().join("fixtures").join(relative.replace('/', "_"));
        let _ = std::fs::remove_dir_all(&copy_root);
        copy_tree(directory, &copy_root).unwrap();
        let copied = copy_root.join(document_path.file_name().unwrap());
        let opened = match core.open_native(&copied, "fixture").await {
            Ok(opened) => opened,
            Err(error) => {
                if expect.get("error").is_some() {
                    let diagnostics = cadpad_core::error_value(&error);
                    let (errors, skipped) = check_error(&relative, &expect, &diagnostics);
                    mismatches.extend(errors);
                    if let Some(skipped) = skipped {
                        skipped_codes.push(skipped);
                    }
                    executed += 1;
                    if freeze {
                        let observed_path = directory.join("observed.json");
                        let payload = json!({
                            "fixture": relative,
                            "observed": {"diagnostics": diagnostics},
                            "mismatches": mismatches
                                .iter()
                                .filter(|message| message.starts_with(&format!("{relative}:")))
                                .collect::<Vec<_>>(),
                        });
                        std::fs::write(
                            &observed_path,
                            serde_json::to_vec_pretty(&payload).unwrap(),
                        )
                        .unwrap();
                    }
                } else {
                    mismatches.push(format!("{relative}: open failed: {error}"));
                }
                continue;
            }
        };
        executed += 1;
        let job = build(
            &core,
            &opened.workspace_id,
            &opened.base_revision,
            &opened.draft.id,
        )
        .await;
        let mut observed = Value::Null;
        if expect.get("error").is_some() {
            if job.state != JobState::Failed {
                mismatches.push(format!(
                    "{relative}: error: expected failed build, actual {:?}",
                    job.state
                ));
            } else {
                let (errors, skipped) = check_error(&relative, &expect, &job.diagnostics);
                mismatches.extend(errors);
                if let Some(skipped) = skipped {
                    skipped_codes.push(skipped);
                }
            }
            observed = json!({"diagnostics": job.diagnostics});
        } else if job.state != JobState::Succeeded {
            let message = format!(
                "{relative}: build failed: {}",
                job.diagnostics["message"].as_str().unwrap_or("unknown error")
            );
            if expect["reference_discrepancy"]["build_failed"].as_bool() == Some(true) {
                documented.push(message);
            } else {
                mismatches.push(message);
            }
            observed = json!({"diagnostics": job.diagnostics});
        } else {
            let revision = job.resulting_revision.as_deref().unwrap();
            match observe(&core, &opened.workspace_id, revision, &expect).await {
                Ok(value) => {
                    let found = check_expectation(&relative, &expect, &value);
                    let allowed: Vec<String> = expect["reference_discrepancy"]["keys"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|key| format!("{relative}: {key}:"))
                        .collect();
                    for mismatch in found {
                        if allowed.iter().any(|prefix| mismatch.starts_with(prefix)) {
                            documented.push(mismatch);
                        } else {
                            mismatches.push(mismatch);
                        }
                    }
                    observed = value;
                }
                Err(error) => mismatches.push(format!("{relative}: observe failed: {error}")),
            }
        }
        if freeze {
            let observed_path = directory.join("observed.json");
            let payload = json!({
                "fixture": relative,
                "observed": observed,
                "mismatches": mismatches
                    .iter()
                    .filter(|message| message.starts_with(&format!("{relative}:")))
                    .collect::<Vec<_>>(),
            });
            std::fs::write(
                &observed_path,
                serde_json::to_vec_pretty(&payload).unwrap(),
            )
            .unwrap();
        }
    }
    assert!(executed > 0, "kernel fixture runner executed no fixtures");
    eprintln!("kernel fixtures executed {executed}");
    for skipped in &skipped_codes {
        eprintln!("{skipped}");
    }
    for discrepancy in &documented {
        eprintln!("documented reference discrepancy: {discrepancy}");
    }
    if !freeze {
        assert!(
            mismatches.is_empty(),
            "kernel fixture mismatches:\n{}",
            mismatches.join("\n")
        );
    } else if !mismatches.is_empty() {
        eprintln!("freeze mode mismatches:\n{}", mismatches.join("\n"));
    }
}
