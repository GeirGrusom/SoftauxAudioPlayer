//! Presets that ship inside a plugin package.
//!
//! A preset is a text file under `presets/` in the package: a TOML table
//! from parameter id to value. Its name is the file's name without the
//! extension.

use std::io::{Read, Seek};

use zip::ZipArchive;

use crate::manifest::{Manifest, ParamKind};
use crate::package::PackageLimits;
use crate::params::{ParamValue, fit};

/// A named set of parameter values, by parameter id.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    pub values: Vec<(String, ParamValue)>,
}

/// Why a preset could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PresetError {
    #[error("the preset is not valid TOML: {0}")]
    Syntax(String),
    #[error("the preset's value for `{0}` is not of the parameter's type")]
    WrongType(String),
}

/// Reads the values of a preset for the plugin `manifest` describes, in
/// manifest order. Values are brought into the parameters' ranges. An entry
/// for a parameter the plugin does not have is passed over, so that a preset
/// outlives a parameter.
pub fn parse(manifest: &Manifest, text: &str) -> Result<Vec<(String, ParamValue)>, PresetError> {
    let table: toml::Table = text
        .parse()
        .map_err(|error: toml::de::Error| PresetError::Syntax(error.message().to_owned()))?;
    let mut values = Vec::new();
    for param in &manifest.params {
        let Some(given) = table.get(&param.id) else {
            continue;
        };
        let value = match (&param.kind, given) {
            (ParamKind::Float { .. }, toml::Value::Float(number)) => {
                Some(ParamValue::Number(*number as f32))
            }
            (ParamKind::Float { .. }, toml::Value::Integer(number)) => {
                Some(ParamValue::Number(*number as f32))
            }
            (ParamKind::Int { .. }, toml::Value::Integer(number)) => {
                i32::try_from(*number).ok().map(ParamValue::Integer)
            }
            (ParamKind::Bool { .. }, toml::Value::Boolean(toggle)) => {
                Some(ParamValue::Toggle(*toggle))
            }
            (ParamKind::Enum { choices, .. }, toml::Value::String(name)) => choices
                .iter()
                .position(|choice| choice == name)
                .and_then(|index| u32::try_from(index).ok())
                .map(ParamValue::Choice),
            _ => None,
        };
        let value = value
            .and_then(|value| fit(param, value))
            .ok_or_else(|| PresetError::WrongType(param.id.clone()))?;
        values.push((param.id.clone(), value));
    }
    Ok(values)
}

/// The presets in the package read from `package`, ordered by name. A preset
/// that cannot be read or used is left out.
pub fn read_shipped(
    package: impl Read + Seek,
    manifest: &Manifest,
    limits: &PackageLimits,
) -> Vec<Preset> {
    let Ok(mut archive) = ZipArchive::new(package) else {
        return Vec::new();
    };
    let mut presets = Vec::new();
    for index in 0..archive.len() {
        let Ok(mut entry) = archive.by_index(index) else {
            continue;
        };
        let Some(file) = entry
            .name()
            .ok()
            .and_then(|name| name.strip_prefix("presets/").map(str::to_owned))
        else {
            continue;
        };
        if entry.is_dir() || entry.size() > limits.preset {
            continue;
        }
        let mut text = String::new();
        // The declared size is not trusted: no more than the limit is read.
        if (&mut entry)
            .take(limits.preset)
            .read_to_string(&mut text)
            .is_err()
        {
            continue;
        }
        let name = file
            .rsplit_once('.')
            .map_or(file.as_str(), |(stem, _)| stem);
        if let Ok(values) = parse(manifest, &text) {
            presets.push(Preset {
                name: name.to_owned(),
                values,
            });
        }
    }
    presets.sort_by(|a, b| a.name.cmp(&b.name));
    presets
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use softaux_test_fixtures::Fixture;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    fn gain() -> Manifest {
        Manifest::parse(Fixture::Gain.manifest()).unwrap()
    }

    fn package(presets: &[(&str, &str)]) -> Cursor<Vec<u8>> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in presets {
            writer
                .start_file(format!("presets/{name}"), SimpleFileOptions::default())
                .unwrap();
            writer.write_all(contents.as_bytes()).unwrap();
        }
        writer.finish().unwrap()
    }

    // nornheim: SOFT-21
    #[test]
    fn preset_gives_the_value_of_the_parameter_it_names() {
        let values = parse(&gain(), "gain = 2.0");

        assert_eq!(
            values,
            Ok(vec![("gain".to_owned(), ParamValue::Number(2.0))])
        );
    }

    // nornheim: SOFT-21
    #[test]
    fn preset_value_outside_the_range_is_brought_into_it() {
        let values = parse(&gain(), "gain = 100.0");

        assert_eq!(
            values,
            Ok(vec![("gain".to_owned(), ParamValue::Number(4.0))])
        );
    }

    // nornheim: SOFT-21
    #[test]
    fn preset_entry_for_a_parameter_the_plugin_lacks_is_passed_over() {
        let values = parse(&gain(), "gain = 2.0\nwidth = 3");

        assert_eq!(
            values,
            Ok(vec![("gain".to_owned(), ParamValue::Number(2.0))])
        );
    }

    // nornheim: SOFT-21
    #[test]
    fn preset_value_of_the_wrong_type_is_rejected_naming_the_parameter() {
        let values = parse(&gain(), "gain = true");

        assert_eq!(values, Err(PresetError::WrongType("gain".into())));
    }

    // nornheim: SOFT-21/AC7
    #[test]
    fn shipped_presets_are_read_by_name_in_name_order() {
        let package = package(&[("loud.toml", "gain = 2.0"), ("half.toml", "gain = 0.5")]);

        let presets = read_shipped(package, &gain(), &PackageLimits::default());

        assert_eq!(
            presets,
            [
                Preset {
                    name: "half".into(),
                    values: vec![("gain".to_owned(), ParamValue::Number(0.5))],
                },
                Preset {
                    name: "loud".into(),
                    values: vec![("gain".to_owned(), ParamValue::Number(2.0))],
                },
            ]
        );
    }

    // nornheim: SOFT-21/AC7
    #[test]
    fn shipped_preset_that_cannot_be_used_is_left_out_of_the_list() {
        let package = package(&[("broken.toml", "gain = ["), ("loud.toml", "gain = 2.0")]);

        let presets = read_shipped(package, &gain(), &PackageLimits::default());

        let names: Vec<_> = presets.iter().map(|preset| preset.name.as_str()).collect();
        assert_eq!(names, ["loud"]);
    }
}
