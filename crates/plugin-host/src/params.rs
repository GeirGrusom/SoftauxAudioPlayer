//! Parameter values as plugins receive them.

pub use crate::bindings::types::ParamValue;
use crate::manifest::{Manifest, Param, ParamKind};

/// The default value of a parameter.
pub fn default_of(param: &Param) -> ParamValue {
    match &param.kind {
        ParamKind::Float { default, .. } => ParamValue::Number(*default),
        ParamKind::Int { default, .. } => ParamValue::Integer(*default),
        ParamKind::Bool { default } => ParamValue::Toggle(*default),
        ParamKind::Enum { default, .. } => ParamValue::Choice(*default),
    }
}

/// The default value of every parameter of a plugin, in manifest order: what
/// a plugin is given when the listener has changed nothing.
pub fn defaults(manifest: &Manifest) -> Vec<ParamValue> {
    manifest.params.iter().map(default_of).collect()
}

/// `value` brought into the range the manifest declares for `param`. `None`
/// when the value is of another type than the parameter.
pub fn fit(param: &Param, value: ParamValue) -> Option<ParamValue> {
    match (&param.kind, value) {
        (
            ParamKind::Float {
                min, max, default, ..
            },
            ParamValue::Number(number),
        ) => {
            // A value that is not a number at all becomes the default.
            let number = if number.is_nan() {
                *default
            } else {
                number.clamp(*min, *max)
            };
            Some(ParamValue::Number(number))
        }
        (ParamKind::Int { min, max, .. }, ParamValue::Integer(integer)) => {
            Some(ParamValue::Integer(integer.clamp(*min, *max)))
        }
        (ParamKind::Bool { .. }, ParamValue::Toggle(toggle)) => Some(ParamValue::Toggle(toggle)),
        (ParamKind::Enum { choices, .. }, ParamValue::Choice(choice)) => {
            let last = u32::try_from(choices.len().saturating_sub(1)).unwrap_or(u32::MAX);
            Some(ParamValue::Choice(choice.min(last)))
        }
        _ => None,
    }
}

/// The value of every one of a plugin's parameters, in their order: the stored
/// value where one is stored under the parameter's id and fits, and the
/// default otherwise.
pub fn in_order(params: &[Param], stored: &[(String, ParamValue)]) -> Vec<ParamValue> {
    params
        .iter()
        .map(|param| {
            stored
                .iter()
                .find(|(id, _)| *id == param.id)
                .and_then(|(_, value)| fit(param, *value))
                .unwrap_or_else(|| default_of(param))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // nornheim: SOFT-13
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

    fn eq() -> Manifest {
        Manifest::parse(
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
min = -12.0
max = 12.0
default = 0.0

[[param]]
id = "bands"
name = "Bands"
type = "int"
min = 1
max = 10
default = 5

[[param]]
id = "shape"
name = "Shape"
type = "enum"
choices = ["bell", "shelf"]
default = "bell"
"#,
        )
        .unwrap()
    }

    // nornheim: SOFT-21/AC3
    #[test]
    fn float_above_the_range_fits_as_the_maximum() {
        let manifest = eq();

        let fitted = fit(&manifest.params[0], ParamValue::Number(40.0));

        assert_eq!(fitted, Some(ParamValue::Number(12.0)));
    }

    // nornheim: SOFT-21
    #[test]
    fn float_that_is_not_a_number_fits_as_the_default() {
        let manifest = eq();

        let fitted = fit(&manifest.params[0], ParamValue::Number(f32::NAN));

        assert_eq!(fitted, Some(ParamValue::Number(0.0)));
    }

    // nornheim: SOFT-21/AC3
    #[test]
    fn integer_below_the_range_fits_as_the_minimum() {
        let manifest = eq();

        let fitted = fit(&manifest.params[1], ParamValue::Integer(-3));

        assert_eq!(fitted, Some(ParamValue::Integer(1)));
    }

    // nornheim: SOFT-21/AC3
    #[test]
    fn choice_beyond_the_choices_fits_as_the_last_choice() {
        let manifest = eq();

        let fitted = fit(&manifest.params[2], ParamValue::Choice(9));

        assert_eq!(fitted, Some(ParamValue::Choice(1)));
    }

    // nornheim: SOFT-21
    #[test]
    fn value_of_another_type_than_the_parameter_fits_as_none() {
        let manifest = eq();

        let fitted = fit(&manifest.params[0], ParamValue::Toggle(true));

        assert_eq!(fitted, None);
    }

    // nornheim: SOFT-21
    #[test]
    fn values_in_order_take_stored_values_by_id_and_defaults_for_the_rest() {
        let manifest = eq();
        let stored = [
            ("shape".to_owned(), ParamValue::Choice(1)),
            ("gone".to_owned(), ParamValue::Number(1.0)),
            ("gain".to_owned(), ParamValue::Number(99.0)),
        ];

        let values = in_order(&manifest.params, &stored);

        assert_eq!(
            values,
            [
                ParamValue::Number(12.0),
                ParamValue::Integer(5),
                ParamValue::Choice(1)
            ]
        );
    }
}
