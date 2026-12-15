//! Print the generated native document schema and operation capabilities.
fn main() {
    let value = serde_json::json!({
        "schema": cadpad_core::native::schema(),
        "capabilities": cadpad_core::native::capabilities(),
    });
    println!("{}", serde_json::to_string_pretty(&value).unwrap());
}
