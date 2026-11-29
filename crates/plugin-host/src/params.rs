//! Parameter values as plugins receive them.

use crate::bindings::types::ParamValue;
use crate::manifest::{Manifest, ParamKind};

/// The default value of every parameter of a plugin, in manifest order: what
/// a plugin is given when the listener has changed nothing.
pub fn defaults(manifest: &Manifest) -> Vec<ParamValue> {
    manifest
        .params
        .iter()
        .map(|param| match &param.kind {
            ParamKind::Float { default, .. } => ParamValue::Number(*default),
            ParamKind::Int { default, .. } => ParamValue::Integer(*default),
            ParamKind::Bool { default } => ParamValue::Toggle(*default),
            ParamKind::Enum { default, .. } => ParamValue::Choice(*default),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_hold_one_value_per_parameter_in_manifest_order_and_type() {
        let manifest = Manifest::parse(
            r#"
[plugin]
id = "com.example.eq"
name = "EQ"
version = "1.0.0"
kind = "dsp"
api = "0.1"

[[param]]
id = "gain"
name = "Gain"
type = "float"
min = 0.0
max = 2.0
default = 1.5

[[param]]
id = "steps"
name = "Steps"
type = "int"
min = 0
max = 10
default = 4

[[param]]
id = "on"
name = "On"
type = "bool"
default = true

[[param]]
id = "mode"
name = "Mode"
type = "enum"
choices = ["soft", "hard"]
default = "hard"
"#,
        )
        .unwrap();

        assert_eq!(
            defaults(&manifest),
            [
                ParamValue::Number(1.5),
                ParamValue::Integer(4),
                ParamValue::Toggle(true),
                ParamValue::Choice(1),
            ]
        );
    }
}
