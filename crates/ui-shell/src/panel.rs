//! Parameter panels, worked out from what a plugin's manifest declares.
//!
//! Plugins do not draw their own settings. A panel is built from the
//! parameter declarations alone, without loading the plugin, and the same
//! panel serves an effect in the chain, the visualizer and a decoder.
//!
//! Everything a plugin supplies is text to be shown as it is, and no more
//! of it than fits: names and units are cut to a length here.

use softaux_playback_core::state::{Param, ParamKind, ParamValue, ParamValues, Scale};

/// The most characters shown of a name a plugin supplies.
pub const NAME_CHARS: usize = 64;

/// The most characters shown of a unit.
pub const UNIT_CHARS: usize = 12;

/// The most choices shown for one parameter.
pub const CHOICES_SHOWN: usize = 64;

/// Text a plugin supplied, made safe to show: without control characters
/// and no longer than `limit`.
pub fn plain(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(limit)
        .collect()
}

/// What kind of control a row of a panel is.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlKind {
    /// A heading over the parameters that share a prefix.
    Heading,
    /// A number set with a slider or typed.
    Number,
    /// A switch.
    Toggle,
    /// One of a list.
    Choice(Vec<String>),
}

/// One row of a panel.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    /// Which parameter the control sets: its place in the manifest. `None`
    /// for a heading.
    pub param: Option<usize>,
    pub kind: ControlKind,
    pub name: String,
    pub unit: String,
    /// Where the slider stands, from 0 to 1.
    pub position: f32,
    /// How far one step moves the slider.
    pub position_step: f32,
    /// The value as text, without the unit.
    pub text: String,
    /// The value of a switch, or the index of a choice.
    pub index: i32,
    /// Whether the value is the one the plugin starts with.
    pub is_default: bool,
}

/// The value a parameter starts with.
pub fn default_of(param: &Param) -> ParamValue {
    match &param.kind {
        ParamKind::Float { default, .. } => ParamValue::Number(*default),
        ParamKind::Int { default, .. } => ParamValue::Integer(*default),
        ParamKind::Bool { default } => ParamValue::Toggle(*default),
        ParamKind::Enum { default, .. } => ParamValue::Choice(*default),
    }
}

/// A number as short as it can be written and still be told from its
/// neighbours a step away.
fn number_text(value: f32, step: Option<f32>) -> String {
    let decimals = match step {
        Some(step) if step >= 1.0 => 0,
        Some(step) if step >= 0.1 => 1,
        Some(step) if step >= 0.01 => 2,
        Some(_) => 3,
        None if value.abs() >= 100.0 => 1,
        None => 2,
    };
    format!("{value:.decimals$}")
}

/// Where a value stands on a slider from 0 to 1, on the scale the manifest
/// asks for. A logarithmic scale is used only where it can be: with both
/// ends above zero.
pub fn position_of(value: f32, min: f32, max: f32, scale: Scale) -> f32 {
    if max <= min {
        return 0.0;
    }
    let position = if scale == Scale::Logarithmic && min > 0.0 {
        (value.max(min) / min).ln() / (max / min).ln()
    } else {
        (value - min) / (max - min)
    };
    position.clamp(0.0, 1.0)
}

/// The value at a place on a slider from 0 to 1.
pub fn value_at(position: f32, min: f32, max: f32, scale: Scale) -> f32 {
    let position = position.clamp(0.0, 1.0);
    if scale == Scale::Logarithmic && min > 0.0 && max > min {
        min * (max / min).powf(position)
    } else {
        min + (max - min) * position
    }
}

/// A value brought to the nearest whole number of steps from the minimum.
fn snapped(value: f32, min: f32, step: Option<f32>) -> f32 {
    match step {
        Some(step) if step > 0.0 => min + ((value - min) / step).round() * step,
        _ => value,
    }
}

/// The value a numeric parameter takes when its slider is put at
/// `position`: on the manifest's scale, at a whole step, within the range.
pub fn value_from_slider(param: &Param, position: f32) -> Option<ParamValue> {
    match &param.kind {
        ParamKind::Float {
            min,
            max,
            scale,
            step,
            ..
        } => {
            let value = snapped(value_at(position, *min, *max, *scale), *min, *step);
            Some(ParamValue::Number(value.clamp(*min, *max)))
        }
        ParamKind::Int { min, max, step, .. } => {
            let value = value_at(position, *min as f32, *max as f32, Scale::Linear);
            let step = step.map(|step| step as f32).or(Some(1.0));
            let value = snapped(value, *min as f32, step).round() as i32;
            Some(ParamValue::Integer(value.clamp(*min, *max)))
        }
        ParamKind::Bool { .. } | ParamKind::Enum { .. } => None,
    }
}

/// The value typed for a numeric parameter. A unit after the number is
/// passed over, and a comma is read as a decimal point. What is not a
/// number gives nothing; a number outside the range is for Playback Core
/// to bring into it.
pub fn value_from_text(param: &Param, text: &str) -> Option<ParamValue> {
    let number: String = text
        .trim()
        .chars()
        .map(|character| if character == ',' { '.' } else { character })
        .take_while(|character| character.is_ascii_digit() || "+-.eE".contains(*character))
        .collect();
    match &param.kind {
        ParamKind::Float { .. } => number
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite())
            .map(ParamValue::Number),
        ParamKind::Int { .. } => number
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite())
            .map(|value| ParamValue::Integer(value.round() as i32)),
        ParamKind::Bool { .. } | ParamKind::Enum { .. } => None,
    }
}

/// The heading a parameter belongs under: what comes before the last dot
/// of its id. A parameter without a dot belongs under none.
pub fn group_of(param: &Param) -> Option<&str> {
    param.id.rsplit_once('.').map(|(group, _)| group)
}

/// The rows of a panel for these parameters and their values, in manifest
/// order, with a heading before each run of parameters that share a
/// prefix. A parameter without a value stored is shown at its default.
pub fn controls(params: &[Param], values: &ParamValues) -> Vec<Control> {
    let mut rows = Vec::new();
    let mut heading: Option<&str> = None;
    for (index, param) in params.iter().enumerate() {
        let group = group_of(param);
        if group != heading {
            heading = group;
            if let Some(group) = group {
                rows.push(Control {
                    param: None,
                    kind: ControlKind::Heading,
                    name: plain(group, NAME_CHARS),
                    unit: String::new(),
                    position: 0.0,
                    position_step: 0.0,
                    text: String::new(),
                    index: 0,
                    is_default: true,
                });
            }
        }
        let default = default_of(param);
        let value = values
            .iter()
            .find(|(id, _)| *id == param.id)
            .map_or(default, |(_, value)| *value);
        let mut row = Control {
            param: Some(index),
            kind: ControlKind::Number,
            name: plain(&param.name, NAME_CHARS),
            unit: plain(param.unit.as_deref().unwrap_or(""), UNIT_CHARS),
            position: 0.0,
            position_step: 0.05,
            text: String::new(),
            index: 0,
            is_default: value == default,
        };
        match (&param.kind, value) {
            (
                ParamKind::Float {
                    min,
                    max,
                    scale,
                    step,
                    ..
                },
                ParamValue::Number(number),
            ) => {
                row.position = position_of(number, *min, *max, *scale);
                // A step in the value is a step of the slider on a linear
                // scale; on a logarithmic one the slider moves by twentieths.
                if let (Some(step), Scale::Linear) = (step, scale)
                    && max > min
                {
                    row.position_step = (step / (max - min)).clamp(0.001, 1.0);
                }
                row.text = number_text(number, *step);
            }
            (ParamKind::Int { min, max, step, .. }, ParamValue::Integer(integer)) => {
                row.position = position_of(integer as f32, *min as f32, *max as f32, Scale::Linear);
                if max > min {
                    row.position_step =
                        (step.unwrap_or(1).max(1) as f32 / (*max - *min) as f32).clamp(0.001, 1.0);
                }
                row.text = integer.to_string();
            }
            (ParamKind::Bool { .. }, ParamValue::Toggle(on)) => {
                row.kind = ControlKind::Toggle;
                row.index = i32::from(on);
            }
            (ParamKind::Enum { choices, .. }, ParamValue::Choice(choice)) => {
                row.kind = ControlKind::Choice(
                    choices
                        .iter()
                        .take(CHOICES_SHOWN)
                        .map(|choice| plain(choice, NAME_CHARS))
                        .collect(),
                );
                row.index = i32::try_from(choice).unwrap_or(0);
            }
            // A value of another type than its parameter: shown as the
            // parameter's kind with nothing set.
            (ParamKind::Bool { .. }, _) => row.kind = ControlKind::Toggle,
            (ParamKind::Enum { .. }, _) => row.kind = ControlKind::Choice(Vec::new()),
            (ParamKind::Float { .. } | ParamKind::Int { .. }, _) => {}
        }
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float(id: &str, min: f32, max: f32, default: f32, scale: Scale, step: Option<f32>) -> Param {
        Param {
            id: id.into(),
            name: id.to_uppercase(),
            unit: Some("dB".into()),
            kind: ParamKind::Float {
                min,
                max,
                default,
                scale,
                step,
            },
        }
    }

    fn gain() -> Param {
        float("gain", -12.0, 12.0, 0.0, Scale::Linear, Some(0.5))
    }

    fn frequency() -> Param {
        float(
            "frequency",
            20.0,
            20_000.0,
            1000.0,
            Scale::Logarithmic,
            None,
        )
    }

    fn taps() -> Param {
        Param {
            id: "taps".into(),
            name: "Taps".into(),
            unit: None,
            kind: ParamKind::Int {
                min: 1,
                max: 9,
                default: 3,
                step: Some(2),
            },
        }
    }

    fn shape() -> Param {
        Param {
            id: "shape".into(),
            name: "Shape".into(),
            unit: None,
            kind: ParamKind::Enum {
                choices: vec!["bell".into(), "shelf".into()],
                default: 0,
            },
        }
    }

    fn on() -> Param {
        Param {
            id: "on".into(),
            name: "On".into(),
            unit: None,
            kind: ParamKind::Bool { default: true },
        }
    }

    fn close(value: f32, expected: f32) -> bool {
        (value - expected).abs() < 0.001 * expected.abs().max(1.0)
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn float_parameter_gets_a_slider_at_its_values_place_in_the_range() {
        let rows = controls(&[gain()], &vec![("gain".into(), ParamValue::Number(6.0))]);

        assert_eq!(
            (
                rows[0].kind.clone(),
                rows[0].position,
                rows[0].text.as_str(),
                rows[0].unit.as_str()
            ),
            (ControlKind::Number, 0.75, "6.0", "dB")
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn slider_of_a_float_parameter_moves_by_the_manifests_step() {
        let rows = controls(&[gain()], &Vec::new());

        assert!(close(rows[0].position_step, 0.5 / 24.0));
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn logarithmic_parameter_stands_halfway_at_the_geometric_middle_of_its_range() {
        // The geometric middle of 20 and 20 000 is about 632.
        let rows = controls(
            &[frequency()],
            &vec![("frequency".into(), ParamValue::Number(632.455_5))],
        );

        assert!(
            close(rows[0].position, 0.5),
            "the position was {}",
            rows[0].position
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn slider_halfway_on_a_logarithmic_scale_gives_the_geometric_middle() {
        let value = value_from_slider(&frequency(), 0.5);

        assert!(
            matches!(value, Some(ParamValue::Number(number)) if close(number, 632.455_5)),
            "the value was {value:?}"
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn slider_value_is_brought_to_a_whole_step() {
        // 0.76 of the way from -12 to 12 is 6.24, between the steps 6.0 and
        // 6.5.
        assert_eq!(
            value_from_slider(&gain(), 0.76),
            Some(ParamValue::Number(6.0))
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn integer_parameter_gets_whole_values_at_its_step_from_the_slider() {
        // Steps of two from one: 1, 3, 5, 7, 9. 0.6 of the way is 5.8.
        assert_eq!(
            value_from_slider(&taps(), 0.6),
            Some(ParamValue::Integer(5))
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn bool_parameter_gets_a_switch() {
        let rows = controls(&[on()], &vec![("on".into(), ParamValue::Toggle(false))]);

        assert_eq!(
            (rows[0].kind.clone(), rows[0].index),
            (ControlKind::Toggle, 0)
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn enum_parameter_gets_its_choices_and_the_one_chosen() {
        let rows = controls(&[shape()], &vec![("shape".into(), ParamValue::Choice(1))]);

        assert_eq!(
            (rows[0].kind.clone(), rows[0].index),
            (ControlKind::Choice(vec!["bell".into(), "shelf".into()]), 1)
        );
    }

    // nornheim: SOFT-32
    #[test]
    fn parameter_without_a_stored_value_is_shown_at_its_default() {
        let rows = controls(&[gain()], &Vec::new());

        assert_eq!((rows[0].position, rows[0].is_default), (0.5, true));
    }

    // nornheim: SOFT-32
    #[test]
    fn parameter_away_from_its_default_is_marked_as_changed() {
        let rows = controls(&[gain()], &vec![("gain".into(), ParamValue::Number(3.0))]);

        assert!(!rows[0].is_default);
    }

    // nornheim: SOFT-32/AC3
    #[test]
    fn parameters_sharing_a_dotted_prefix_come_under_one_heading() {
        let named = |id: &str| Param {
            id: id.into(),
            name: id.to_uppercase(),
            ..gain()
        };
        let params = [
            named("mix"),
            named("low.gain"),
            named("low.width"),
            named("high.gain"),
        ];

        let rows = controls(&params, &Vec::new());

        let outline: Vec<(bool, &str)> = rows
            .iter()
            .map(|row| (row.kind == ControlKind::Heading, row.name.as_str()))
            .collect();
        assert_eq!(
            outline,
            [
                (false, "MIX"),
                (true, "low"),
                (false, "LOW.GAIN"),
                (false, "LOW.WIDTH"),
                (true, "high"),
                (false, "HIGH.GAIN"),
            ]
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn typed_number_with_its_unit_is_read_as_the_number() {
        assert_eq!(
            value_from_text(&gain(), " -3,5 dB"),
            Some(ParamValue::Number(-3.5))
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn typed_number_for_an_integer_parameter_is_rounded() {
        assert_eq!(
            value_from_text(&taps(), "4.6"),
            Some(ParamValue::Integer(5))
        );
    }

    // nornheim: SOFT-32/AC2
    #[test]
    fn typed_text_that_is_not_a_number_gives_no_value() {
        assert_eq!(value_from_text(&gain(), "loud"), None);
    }

    // nornheim: SOFT-32/AC7
    #[test]
    fn plugin_text_is_shown_without_control_characters_and_cut_to_the_limit() {
        let name = format!("Gain\u{1b}[31m\n{}", "x".repeat(200));
        let param = Param { name, ..gain() };

        let rows = controls(&[param], &Vec::new());

        assert_eq!(
            (rows[0].name.chars().count(), &rows[0].name[..9]),
            (NAME_CHARS, "Gain[31mx")
        );
    }

    // nornheim: SOFT-32/AC7
    #[test]
    fn unit_longer_than_fits_is_cut() {
        let param = Param {
            unit: Some("decibels relative to full scale".into()),
            ..gain()
        };

        let rows = controls(&[param], &Vec::new());

        assert_eq!(rows[0].unit, "decibels rel");
    }
}
