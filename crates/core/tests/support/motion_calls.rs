//! Direct calls into the live motion engine (joint targets, simulation and
//! playback). These are not assistant tools; tests drive them by name with
//! JSON arguments so engine coverage reads like the other tool calls.
use cadpad_core::{Core, Error, Result};
use serde_json::{Value, json};

pub async fn motion_call(core: &Core, actor: &str, name: &str, arguments: Value) -> Result<Value> {
    fn parse<T: serde::de::DeserializeOwned>(arguments: Value) -> Result<T> {
        serde_json::from_value(arguments)
            .map_err(|error| Error::domain("INVALID_REQUEST", error.to_string()))
    }
    match name {
        "set_joint_coordinate" => Ok(json!(core.set_coordinate(actor, parse(arguments)?).await?)),
        "control_simulation" => Ok(json!(
            core.control_simulation(actor, parse(arguments)?).await?
        )),
        "control_playback" => Ok(json!(
            core.control_playback(actor, parse(arguments)?).await?
        )),
        other => panic!("{other} is not a motion engine call"),
    }
}
