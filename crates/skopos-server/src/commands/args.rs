//! Command arguments and results (decision 14 of the F0 brief). Arguments are the desktop's,
//! camelCase; a missing or wrong one answers 200 `{"error": InvalidInput}`. Only a missing
//! field is named: serde's other messages can quote the value, which may be a Secret's.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use skopos_core::error::{CoreResult, ErrorCode, IpcError};

use super::{CommandFailure, CommandResult};

pub const INVALID_ARGUMENTS_MESSAGE: &str = "Invalid arguments";
pub const ENCODE_MESSAGE: &str = "The result could not be encoded";

/// The arguments of a call as `T`.
pub fn parse_args<T: DeserializeOwned>(args: &Value) -> Result<T, CommandFailure> {
    T::deserialize(args).map_err(|error| {
        let text = error.to_string();
        let message = if text.starts_with("missing field") {
            format!("{INVALID_ARGUMENTS_MESSAGE}: {text}")
        } else {
            INVALID_ARGUMENTS_MESSAGE.to_string()
        };
        CommandFailure::Error(IpcError::new(ErrorCode::InvalidInput, message))
    })
}

/// `value` as the command's result.
pub fn to_result<T: Serialize + ?Sized>(value: &T) -> CommandResult {
    serde_json::to_value(value)
        .map_err(|_| CommandFailure::Error(IpcError::new(ErrorCode::Internal, ENCODE_MESSAGE)))
}

/// A core call's result as the command's: its value, or its error as 200 `{"error": ...}`.
pub fn answer<T: Serialize>(result: CoreResult<T>) -> CommandResult {
    match result {
        Ok(value) => to_result(&value),
        Err(error) => Err(CommandFailure::Error(error)),
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Example {
        cluster_id: String,
        namespace: Option<String>,
    }

    #[test]
    fn arguments_are_camel_case_and_a_bad_one_is_invalid_input() {
        let parsed: Example = parse_args(&json!({ "clusterId": "alpha" })).expect("parsed");
        assert_eq!(
            parsed,
            Example {
                cluster_id: "alpha".to_string(),
                namespace: None,
            }
        );
        let Err(CommandFailure::Error(missing)) = parse_args::<Example>(&json!({})) else {
            panic!("a missing argument is refused");
        };
        assert_eq!(missing.code, ErrorCode::InvalidInput);
        assert!(missing.message.starts_with(INVALID_ARGUMENTS_MESSAGE));
        assert!(missing.message.contains("clusterId"), "{}", missing.message);
        let Err(CommandFailure::Error(wrong)) =
            parse_args::<Example>(&json!({ "clusterId": "hidden-value", "namespace": 7 }))
        else {
            panic!("a wrong argument is refused");
        };
        assert_eq!(wrong.code, ErrorCode::InvalidInput);
        assert_eq!(wrong.message, INVALID_ARGUMENTS_MESSAGE);
    }

    #[test]
    fn results_encode_and_core_errors_pass_through() {
        assert_eq!(to_result(&["a"]), Ok(json!(["a"])));
        assert_eq!(answer(Ok::<(), IpcError>(())), Ok(Value::Null));
        let error = IpcError::new(ErrorCode::NotFound, "no cluster beta");
        assert_eq!(
            answer::<()>(Err(error.clone())),
            Err(CommandFailure::Error(error))
        );
    }
}
