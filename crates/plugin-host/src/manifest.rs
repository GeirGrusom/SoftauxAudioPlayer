//! `manifest.toml`: what a plugin package says about itself.
//!
//! The manifest is read and checked without loading the plugin. Everything in
//! it is untrusted text: it is validated here, length-limited, and anything
//! that does not fit the schema is refused with a message naming the problem.
//! The schema is defined in "Plugin SDK Design".

use std::collections::HashSet;
use std::fmt;

use semver::Version;
use serde::Deserialize;

/// The kind of a plugin: which world its component exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginKind {
    Decoder,
    Dsp,
    Visualizer,
    Stretcher,
}

impl PluginKind {
    /// The name used for the kind in manifests and in the WIT package.
    pub fn name(self) -> &'static str {
        match self {
            Self::Decoder => "decoder",
            Self::Dsp => "dsp",
            Self::Visualizer => "visualizer",
            Self::Stretcher => "stretcher",
        }
    }
}

impl fmt::Display for PluginKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A version of the plugin interface, as manifests state it: major and minor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ApiVersion {
    pub major: u64,
    pub minor: u64,
}

impl ApiVersion {
    pub const fn new(major: u64, minor: u64) -> Self {
        Self { major, minor }
    }

    fn parse(text: &str) -> Option<Self> {
        let (major, minor) = text.split_once('.')?;
        Some(Self {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
        })
    }

    /// Whether a host implementing `self` loads a plugin built against
    /// `plugin`. Within a major version additions are compatible, so a plugin
    /// built against an older minor version loads. Before 1.0 the interface
    /// may change freely, so the versions must be equal.
    pub fn loads(self, plugin: ApiVersion) -> bool {
        if self.major == 0 {
            self == plugin
        } else {
            self.major == plugin.major && plugin.minor <= self.minor
        }
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// How a numeric control maps its travel onto its range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    Linear,
    Logarithmic,
}

/// The type of a parameter, with the range and default that go with it.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamKind {
    Float {
        min: f32,
        max: f32,
        default: f32,
        scale: Scale,
        step: Option<f32>,
    },
    Int {
        min: i32,
        max: i32,
        default: i32,
        step: Option<i32>,
    },
    Bool {
        default: bool,
    },
    Enum {
        choices: Vec<String>,
        /// Index into `choices`.
        default: u32,
    },
}

/// One parameter. Its position in `Manifest::params` is the index the plugin
/// is given values by.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub id: String,
    pub name: String,
    pub unit: Option<String>,
    pub kind: ParamKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format {
    pub name: String,
    pub description: Option<String>,
}

/// The `[decoder]` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderSection {
    /// Lowercase, without the dot.
    pub extensions: Vec<String>,
    pub media_types: Vec<String>,
    pub formats: Vec<Format>,
}

/// The channel layouts a DSP plugin accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Channels {
    Any,
    Layouts(Vec<String>),
}

/// The `[dsp]` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DspSection {
    pub channels: Channels,
    pub block_arena_extra_kib: u32,
}

/// A validated manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub kind: PluginKind,
    pub api: ApiVersion,
    pub author: Option<String>,
    pub description: Option<String>,
    /// Requested linear memory ceiling. The host may lower it.
    pub memory_mib: Option<u32>,
    /// Requested GPU memory budget. Visualizers only.
    pub gpu_memory_mib: Option<u32>,
    /// Present exactly when `kind` is `Decoder`.
    pub decoder: Option<DecoderSection>,
    /// Present exactly when `kind` is `Dsp`.
    pub dsp: Option<DspSection>,
    pub params: Vec<Param>,
}

/// Why a manifest was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ManifestError {
    #[error("the manifest is not valid TOML for the manifest schema: {0}")]
    Syntax(String),
    #[error("{field} is \"{value}\", which is not valid: {rule}")]
    Invalid {
        field: String,
        value: String,
        rule: &'static str,
    },
    #[error("{field} is longer than {limit} characters")]
    TooLong { field: &'static str, limit: usize },
    #[error("section [{section}] is only for {kind} plugins, and this is a {actual} plugin")]
    SectionForOtherKind {
        section: &'static str,
        kind: PluginKind,
        actual: PluginKind,
    },
    #[error("a decoder plugin must list at least one file extension in decoder.extensions")]
    DecoderWithoutExtensions,
    #[error("the manifest declares {count} parameters; the limit is {limit}")]
    TooManyParams { count: usize, limit: usize },
    #[error("parameter id \"{0}\" is used more than once")]
    DuplicateParam(String),
    #[error("parameter \"{param}\": {problem}")]
    Param { param: String, problem: String },
}

const NAME_LIMIT: usize = 100;
const DESCRIPTION_LIMIT: usize = 1000;
const ID_LIMIT: usize = 128;
const PARAM_LIMIT: usize = 256;
const CHOICE_LIMIT: usize = 64;
const KNOWN_LAYOUTS: [&str; 5] = ["mono", "stereo", "quad", "5.1", "7.1"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    plugin: RawPlugin,
    #[serde(default)]
    limits: RawLimits,
    decoder: Option<RawDecoder>,
    dsp: Option<RawDsp>,
    #[serde(default, rename = "param")]
    params: Vec<RawParam>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlugin {
    id: String,
    name: String,
    version: String,
    kind: String,
    api: String,
    author: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawLimits {
    memory_mib: Option<u32>,
    gpu_memory_mib: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDecoder {
    #[serde(default)]
    extensions: Vec<String>,
    #[serde(default)]
    media_types: Vec<String>,
    #[serde(default)]
    formats: Vec<RawFormat>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFormat {
    name: String,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawChannels {
    Word(String),
    Layouts(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDsp {
    channels: Option<RawChannels>,
    block_arena_extra_kib: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawParam {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    min: Option<toml::Value>,
    max: Option<toml::Value>,
    default: Option<toml::Value>,
    step: Option<toml::Value>,
    unit: Option<String>,
    scale: Option<String>,
    choices: Option<Vec<String>>,
}

fn invalid(field: &str, value: &str, rule: &'static str) -> ManifestError {
    ManifestError::Invalid {
        field: field.to_owned(),
        value: value.to_owned(),
        rule,
    }
}

fn limited(field: &'static str, text: &str, limit: usize) -> Result<(), ManifestError> {
    if text.chars().count() > limit {
        Err(ManifestError::TooLong { field, limit })
    } else {
        Ok(())
    }
}

fn is_identifier_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn check_plugin_id(id: &str) -> Result<(), ManifestError> {
    limited("plugin.id", id, ID_LIMIT)?;
    let segments: Vec<&str> = id.split('.').collect();
    if segments.len() < 2
        || !segments
            .iter()
            .all(|segment| is_identifier_segment(segment))
    {
        return Err(invalid(
            "plugin.id",
            id,
            "an id is reverse-DNS: lowercase letters, digits and hyphens in at least two parts separated by dots",
        ));
    }
    Ok(())
}

fn check_param_id(id: &str) -> Result<(), ManifestError> {
    let valid = !id.is_empty()
        && id.len() <= NAME_LIMIT
        && id.split('.').all(|segment| {
            !segment.is_empty()
                && segment.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'-'
                        || byte == b'_'
                })
        });
    if valid {
        Ok(())
    } else {
        Err(ManifestError::Param {
            param: id.to_owned(),
            problem: "an id is lowercase letters, digits, hyphens and underscores, in parts separated by dots".into(),
        })
    }
}

impl Manifest {
    /// Parses and validates the text of a `manifest.toml`.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let raw: RawManifest = toml::from_str(text)
            .map_err(|error| ManifestError::Syntax(error.message().to_owned()))?;

        check_plugin_id(&raw.plugin.id)?;
        if raw.plugin.name.trim().is_empty() {
            return Err(invalid(
                "plugin.name",
                &raw.plugin.name,
                "a plugin needs a name",
            ));
        }
        limited("plugin.name", &raw.plugin.name, NAME_LIMIT)?;
        if let Some(author) = &raw.plugin.author {
            limited("plugin.author", author, NAME_LIMIT)?;
        }
        if let Some(description) = &raw.plugin.description {
            limited("plugin.description", description, DESCRIPTION_LIMIT)?;
        }

        let version = Version::parse(&raw.plugin.version).map_err(|_| {
            invalid(
                "plugin.version",
                &raw.plugin.version,
                "a version is a semantic version such as 1.2.0",
            )
        })?;
        let kind = match raw.plugin.kind.as_str() {
            "decoder" => PluginKind::Decoder,
            "dsp" => PluginKind::Dsp,
            "visualizer" => PluginKind::Visualizer,
            "stretcher" => PluginKind::Stretcher,
            other => {
                return Err(invalid(
                    "plugin.kind",
                    other,
                    "the kind is decoder, dsp, visualizer or stretcher",
                ));
            }
        };
        let api = ApiVersion::parse(&raw.plugin.api).ok_or_else(|| {
            invalid(
                "plugin.api",
                &raw.plugin.api,
                "the interface version is a major and a minor number, such as 1.0",
            )
        })?;

        if raw.limits.memory_mib == Some(0) {
            return Err(invalid(
                "limits.memory_mib",
                "0",
                "a memory ceiling is at least 1",
            ));
        }
        if raw.limits.gpu_memory_mib.is_some() && kind != PluginKind::Visualizer {
            return Err(ManifestError::SectionForOtherKind {
                section: "limits.gpu_memory_mib",
                kind: PluginKind::Visualizer,
                actual: kind,
            });
        }

        let decoder = match (raw.decoder, kind) {
            (Some(section), PluginKind::Decoder) => Some(decoder_section(section)?),
            (None, PluginKind::Decoder) => return Err(ManifestError::DecoderWithoutExtensions),
            (Some(_), actual) => {
                return Err(ManifestError::SectionForOtherKind {
                    section: "decoder",
                    kind: PluginKind::Decoder,
                    actual,
                });
            }
            (None, _) => None,
        };
        let dsp = match (raw.dsp, kind) {
            (section, PluginKind::Dsp) => Some(dsp_section(section)?),
            (Some(_), actual) => {
                return Err(ManifestError::SectionForOtherKind {
                    section: "dsp",
                    kind: PluginKind::Dsp,
                    actual,
                });
            }
            (None, _) => None,
        };

        if raw.params.len() > PARAM_LIMIT {
            return Err(ManifestError::TooManyParams {
                count: raw.params.len(),
                limit: PARAM_LIMIT,
            });
        }
        let mut seen = HashSet::new();
        let mut params = Vec::with_capacity(raw.params.len());
        for raw_param in raw.params {
            check_param_id(&raw_param.id)?;
            if !seen.insert(raw_param.id.clone()) {
                return Err(ManifestError::DuplicateParam(raw_param.id));
            }
            params.push(param(raw_param)?);
        }

        Ok(Manifest {
            id: raw.plugin.id,
            name: raw.plugin.name,
            version,
            kind,
            api,
            author: raw.plugin.author,
            description: raw.plugin.description,
            memory_mib: raw.limits.memory_mib,
            gpu_memory_mib: raw.limits.gpu_memory_mib,
            decoder,
            dsp,
            params,
        })
    }
}

fn decoder_section(raw: RawDecoder) -> Result<DecoderSection, ManifestError> {
    if raw.extensions.is_empty() {
        return Err(ManifestError::DecoderWithoutExtensions);
    }
    for extension in &raw.extensions {
        let valid = !extension.is_empty()
            && extension.len() <= 16
            && extension
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        if !valid {
            return Err(invalid(
                "decoder.extensions",
                extension,
                "an extension is lowercase letters and digits, without the dot",
            ));
        }
    }
    for media_type in &raw.media_types {
        if !media_type.contains('/') || media_type.len() > NAME_LIMIT {
            return Err(invalid(
                "decoder.media_types",
                media_type,
                "a media type has the form type/subtype",
            ));
        }
    }
    let mut formats = Vec::with_capacity(raw.formats.len());
    for format in raw.formats {
        limited("decoder.formats.name", &format.name, NAME_LIMIT)?;
        if let Some(description) = &format.description {
            limited(
                "decoder.formats.description",
                description,
                DESCRIPTION_LIMIT,
            )?;
        }
        formats.push(Format {
            name: format.name,
            description: format.description,
        });
    }
    Ok(DecoderSection {
        extensions: raw.extensions,
        media_types: raw.media_types,
        formats,
    })
}

fn dsp_section(raw: Option<RawDsp>) -> Result<DspSection, ManifestError> {
    let (channels, block_arena_extra_kib) = match raw {
        Some(raw) => (raw.channels, raw.block_arena_extra_kib.unwrap_or(0)),
        None => (None, 0),
    };
    let channels = match channels {
        None => Channels::Any,
        Some(RawChannels::Word(word)) if word == "any" => Channels::Any,
        Some(RawChannels::Word(word)) => {
            return Err(invalid(
                "dsp.channels",
                &word,
                "channels is \"any\" or a list of layouts",
            ));
        }
        Some(RawChannels::Layouts(layouts)) => {
            if let Some(unknown) = layouts
                .iter()
                .find(|layout| !KNOWN_LAYOUTS.contains(&layout.as_str()))
            {
                return Err(invalid(
                    "dsp.channels",
                    unknown,
                    "the layouts are mono, stereo, quad, 5.1 and 7.1",
                ));
            }
            if layouts.is_empty() {
                return Err(invalid(
                    "dsp.channels",
                    "[]",
                    "a list of layouts cannot be empty",
                ));
            }
            Channels::Layouts(layouts)
        }
    };
    Ok(DspSection {
        channels,
        block_arena_extra_kib,
    })
}

fn param(raw: RawParam) -> Result<Param, ManifestError> {
    let problem = |problem: String| ManifestError::Param {
        param: raw.id.clone(),
        problem,
    };
    if raw.name.trim().is_empty() || raw.name.chars().count() > NAME_LIMIT {
        return Err(problem(format!(
            "the name must be between 1 and {NAME_LIMIT} characters"
        )));
    }
    if raw
        .unit
        .as_ref()
        .is_some_and(|unit| unit.chars().count() > 16)
    {
        return Err(problem("the unit is longer than 16 characters".into()));
    }

    let float = |field: &str, value: &Option<toml::Value>| -> Result<Option<f32>, ManifestError> {
        match value {
            None => Ok(None),
            Some(toml::Value::Float(number)) if number.is_finite() => Ok(Some(*number as f32)),
            Some(toml::Value::Integer(number)) => Ok(Some(*number as f32)),
            Some(other) => Err(problem(format!(
                "{field} is {other}, which is not a number"
            ))),
        }
    };
    let int = |field: &str, value: &Option<toml::Value>| -> Result<Option<i32>, ManifestError> {
        match value {
            None => Ok(None),
            Some(toml::Value::Integer(number)) => i32::try_from(*number)
                .map(Some)
                .map_err(|_| problem(format!("{field} is {number}, which is out of range"))),
            Some(other) => Err(problem(format!(
                "{field} is {other}, which is not a whole number"
            ))),
        }
    };
    let required = |field: &str| problem(format!("a {} parameter needs {field}", raw.kind));

    let kind = match raw.kind.as_str() {
        "float" => {
            let min = float("min", &raw.min)?.ok_or_else(|| required("min"))?;
            let max = float("max", &raw.max)?.ok_or_else(|| required("max"))?;
            let default = float("default", &raw.default)?.ok_or_else(|| required("default"))?;
            let step = float("step", &raw.step)?;
            let scale = match raw.scale.as_deref() {
                None | Some("linear") => Scale::Linear,
                Some("log") => Scale::Logarithmic,
                Some(other) => {
                    return Err(problem(format!(
                        "scale is \"{other}\"; it must be \"linear\" or \"log\""
                    )));
                }
            };
            if min >= max {
                return Err(problem(format!("min {min} is not below max {max}")));
            }
            if !(min..=max).contains(&default) {
                return Err(problem(format!(
                    "default {default} is outside the range {min} to {max}"
                )));
            }
            if scale == Scale::Logarithmic && min <= 0.0 {
                return Err(problem(format!(
                    "a log scale needs a min above zero, and min is {min}"
                )));
            }
            if step.is_some_and(|step| step <= 0.0) {
                return Err(problem("step must be above zero".into()));
            }
            ParamKind::Float {
                min,
                max,
                default,
                scale,
                step,
            }
        }
        "int" => {
            let min = int("min", &raw.min)?.ok_or_else(|| required("min"))?;
            let max = int("max", &raw.max)?.ok_or_else(|| required("max"))?;
            let default = int("default", &raw.default)?.ok_or_else(|| required("default"))?;
            let step = int("step", &raw.step)?;
            if min >= max {
                return Err(problem(format!("min {min} is not below max {max}")));
            }
            if !(min..=max).contains(&default) {
                return Err(problem(format!(
                    "default {default} is outside the range {min} to {max}"
                )));
            }
            if step.is_some_and(|step| step <= 0) {
                return Err(problem("step must be above zero".into()));
            }
            ParamKind::Int {
                min,
                max,
                default,
                step,
            }
        }
        "bool" => match raw.default {
            Some(toml::Value::Boolean(default)) => ParamKind::Bool { default },
            Some(ref other) => {
                return Err(problem(format!(
                    "default is {other}, which is not true or false"
                )));
            }
            None => return Err(required("default")),
        },
        "enum" => {
            let choices = raw.choices.clone().ok_or_else(|| required("choices"))?;
            if choices.is_empty() || choices.len() > CHOICE_LIMIT {
                return Err(problem(format!(
                    "an enum parameter has between 1 and {CHOICE_LIMIT} choices"
                )));
            }
            if choices
                .iter()
                .any(|choice| choice.is_empty() || choice.chars().count() > NAME_LIMIT)
            {
                return Err(problem(format!(
                    "a choice must be between 1 and {NAME_LIMIT} characters"
                )));
            }
            let default = match &raw.default {
                Some(toml::Value::String(default)) => choices
                    .iter()
                    .position(|choice| choice == default)
                    .ok_or_else(|| {
                        problem(format!("default \"{default}\" is not one of the choices"))
                    })?,
                Some(other) => {
                    return Err(problem(format!(
                        "default is {other}, which is not one of the choices"
                    )));
                }
                None => return Err(required("default")),
            };
            ParamKind::Enum {
                choices,
                default: default as u32,
            }
        }
        other => {
            return Err(problem(format!(
                "type is \"{other}\"; it must be float, int, bool or enum"
            )));
        }
    };

    Ok(Param {
        id: raw.id,
        name: raw.name,
        unit: raw.unit,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DSP: &str = r#"
[plugin]
id = "com.example.eq"
name = "EQ"
version = "1.2.0"
kind = "dsp"
api = "0.1"
"#;

    const DECODER: &str = r#"
[plugin]
id = "com.example.flac"
name = "FLAC"
version = "1.0.0"
kind = "decoder"
api = "0.1"
"#;

    const STRETCHER: &str = r#"
[plugin]
id = "com.example.stretch"
name = "Stretch"
version = "1.0.0"
kind = "stretcher"
api = "0.1"
"#;

    fn with(base: &str, addition: &str) -> Result<Manifest, ManifestError> {
        Manifest::parse(&format!("{base}\n{addition}"))
    }

    fn replaced(from: &str, to: &str) -> Result<Manifest, ManifestError> {
        Manifest::parse(&DSP.replace(from, to))
    }

    fn param_problem(result: Result<Manifest, ManifestError>) -> String {
        match result {
            Err(ManifestError::Param { problem, .. }) => problem,
            other => panic!("expected a parameter problem, got {other:?}"),
        }
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn minimal_dsp_manifest_parses_with_its_identity() {
        let manifest = Manifest::parse(DSP).unwrap();

        assert_eq!(
            (
                manifest.id.as_str(),
                manifest.kind,
                manifest.api,
                manifest.version
            ),
            (
                "com.example.eq",
                PluginKind::Dsp,
                ApiVersion::new(0, 1),
                Version::new(1, 2, 0)
            )
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn dsp_manifest_without_a_dsp_section_accepts_any_channels() {
        let manifest = Manifest::parse(DSP).unwrap();

        assert_eq!(manifest.dsp.unwrap().channels, Channels::Any);
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn dsp_channel_list_is_kept_in_order() {
        let manifest = with(DSP, "[dsp]\nchannels = [\"mono\", \"stereo\"]").unwrap();

        assert_eq!(
            manifest.dsp.unwrap().channels,
            Channels::Layouts(vec!["mono".into(), "stereo".into()])
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn unknown_channel_layout_is_rejected_naming_it() {
        assert_eq!(
            with(DSP, "[dsp]\nchannels = [\"octo\"]"),
            Err(invalid(
                "dsp.channels",
                "octo",
                "the layouts are mono, stereo, quad, 5.1 and 7.1"
            ))
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn id_with_an_uppercase_letter_is_rejected_naming_the_id() {
        let error = replaced("com.example.eq", "com.Example.eq").unwrap_err();

        assert!(matches!(
            error,
            ManifestError::Invalid { ref field, ref value, .. }
                if field == "plugin.id" && value == "com.Example.eq"
        ));
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn id_of_a_single_part_is_rejected() {
        let error = replaced("com.example.eq", "eq").unwrap_err();

        assert!(matches!(error, ManifestError::Invalid { ref field, .. } if field == "plugin.id"));
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn version_that_is_not_semantic_is_rejected_naming_it() {
        let error = replaced("1.2.0", "latest").unwrap_err();

        assert!(matches!(
            error,
            ManifestError::Invalid { ref field, ref value, .. }
                if field == "plugin.version" && value == "latest"
        ));
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn unknown_kind_is_rejected_naming_it() {
        assert_eq!(
            replaced("kind = \"dsp\"", "kind = \"output\""),
            Err(invalid(
                "plugin.kind",
                "output",
                "the kind is decoder, dsp, visualizer or stretcher"
            ))
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn api_without_a_minor_number_is_rejected_naming_it() {
        let error = replaced("api = \"0.1\"", "api = \"1\"").unwrap_err();

        assert!(matches!(
            error,
            ManifestError::Invalid { ref field, ref value, .. } if field == "plugin.api" && value == "1"
        ));
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn unknown_field_is_rejected_as_a_syntax_error_naming_it() {
        let error = with(DSP, "[extra]\nvalue = 1").unwrap_err();

        assert!(matches!(error, ManifestError::Syntax(ref message) if message.contains("extra")));
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn name_over_the_limit_is_rejected_naming_the_limit() {
        let long_name = "x".repeat(101);

        assert_eq!(
            replaced("name = \"EQ\"", &format!("name = \"{long_name}\"")),
            Err(ManifestError::TooLong {
                field: "plugin.name",
                limit: 100
            })
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn decoder_manifest_lists_its_extensions() {
        let manifest = with(DECODER, "[decoder]\nextensions = [\"flac\", \"fla\"]").unwrap();

        assert_eq!(manifest.decoder.unwrap().extensions, ["flac", "fla"]);
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn decoder_manifest_without_extensions_is_rejected() {
        assert_eq!(
            with(DECODER, "[decoder]\nextensions = []"),
            Err(ManifestError::DecoderWithoutExtensions)
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn decoder_manifest_without_a_decoder_section_is_rejected() {
        assert_eq!(
            Manifest::parse(DECODER),
            Err(ManifestError::DecoderWithoutExtensions)
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn extension_with_a_dot_is_rejected_naming_it() {
        let error = with(DECODER, "[decoder]\nextensions = [\".flac\"]").unwrap_err();

        assert!(matches!(
            error,
            ManifestError::Invalid { ref field, ref value, .. }
                if field == "decoder.extensions" && value == ".flac"
        ));
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn decoder_section_in_a_dsp_manifest_is_rejected_naming_both_kinds() {
        assert_eq!(
            with(DSP, "[decoder]\nextensions = [\"flac\"]"),
            Err(ManifestError::SectionForOtherKind {
                section: "decoder",
                kind: PluginKind::Decoder,
                actual: PluginKind::Dsp,
            })
        );
    }

    // nornheim: SOFT-62/AC2
    #[test]
    fn manifest_of_kind_stretcher_parses_as_a_stretcher() {
        let manifest = Manifest::parse(STRETCHER).unwrap();

        assert_eq!(manifest.kind, PluginKind::Stretcher);
    }

    // nornheim: SOFT-62/AC2
    #[test]
    fn stretcher_manifest_with_parameters_keeps_them() {
        let manifest = with(
            STRETCHER,
            "[[param]]\nid = \"quality\"\nname = \"Quality\"\ntype = \"bool\"\ndefault = true",
        )
        .unwrap();

        assert_eq!(manifest.params[0].id, "quality");
    }

    // nornheim: SOFT-62/AC2
    #[test]
    fn dsp_section_in_a_stretcher_manifest_is_rejected_naming_the_section() {
        assert_eq!(
            with(STRETCHER, "[dsp]\nchannels = \"any\""),
            Err(ManifestError::SectionForOtherKind {
                section: "dsp",
                kind: PluginKind::Dsp,
                actual: PluginKind::Stretcher,
            })
        );
    }

    // nornheim: SOFT-62/AC2
    #[test]
    fn decoder_section_in_a_stretcher_manifest_is_rejected_naming_the_section() {
        assert_eq!(
            with(STRETCHER, "[decoder]\nextensions = [\"flac\"]"),
            Err(ManifestError::SectionForOtherKind {
                section: "decoder",
                kind: PluginKind::Decoder,
                actual: PluginKind::Stretcher,
            })
        );
    }

    // nornheim: SOFT-62/AC2
    #[test]
    fn gpu_memory_limit_in_a_stretcher_manifest_is_rejected_naming_the_limit() {
        assert_eq!(
            with(STRETCHER, "[limits]\ngpu_memory_mib = 64"),
            Err(ManifestError::SectionForOtherKind {
                section: "limits.gpu_memory_mib",
                kind: PluginKind::Visualizer,
                actual: PluginKind::Stretcher,
            })
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn gpu_memory_limit_in_a_dsp_manifest_is_rejected() {
        assert_eq!(
            with(DSP, "[limits]\ngpu_memory_mib = 64"),
            Err(ManifestError::SectionForOtherKind {
                section: "limits.gpu_memory_mib",
                kind: PluginKind::Visualizer,
                actual: PluginKind::Dsp,
            })
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn float_parameter_parses_with_range_default_and_scale() {
        let manifest = with(
            DSP,
            "[[param]]\nid = \"band1.freq\"\nname = \"Frequency\"\ntype = \"float\"\nmin = 20.0\nmax = 20000.0\ndefault = 100.0\nunit = \"Hz\"\nscale = \"log\"",
        )
        .unwrap();

        assert_eq!(
            manifest.params,
            [Param {
                id: "band1.freq".into(),
                name: "Frequency".into(),
                unit: Some("Hz".into()),
                kind: ParamKind::Float {
                    min: 20.0,
                    max: 20000.0,
                    default: 100.0,
                    scale: Scale::Logarithmic,
                    step: None,
                },
            }]
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn enum_parameter_default_is_the_index_of_its_choice() {
        let manifest = with(
            DSP,
            "[[param]]\nid = \"mode\"\nname = \"Mode\"\ntype = \"enum\"\nchoices = [\"soft\", \"hard\"]\ndefault = \"hard\"",
        )
        .unwrap();

        assert_eq!(
            manifest.params[0].kind,
            ParamKind::Enum {
                choices: vec!["soft".into(), "hard".into()],
                default: 1,
            }
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn parameters_keep_the_order_of_the_manifest() {
        let manifest = with(
            DSP,
            "[[param]]\nid = \"b\"\nname = \"B\"\ntype = \"bool\"\ndefault = true\n[[param]]\nid = \"a\"\nname = \"A\"\ntype = \"bool\"\ndefault = false",
        )
        .unwrap();

        let ids: Vec<&str> = manifest
            .params
            .iter()
            .map(|param| param.id.as_str())
            .collect();
        assert_eq!(ids, ["b", "a"]);
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn duplicate_parameter_id_is_rejected_naming_the_id() {
        assert_eq!(
            with(
                DSP,
                "[[param]]\nid = \"gain\"\nname = \"A\"\ntype = \"bool\"\ndefault = true\n[[param]]\nid = \"gain\"\nname = \"B\"\ntype = \"bool\"\ndefault = true",
            ),
            Err(ManifestError::DuplicateParam("gain".into()))
        );
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn float_default_outside_its_range_is_rejected_naming_the_values() {
        let problem = param_problem(with(
            DSP,
            "[[param]]\nid = \"gain\"\nname = \"Gain\"\ntype = \"float\"\nmin = 0.0\nmax = 1.0\ndefault = 2.0",
        ));

        assert_eq!(problem, "default 2 is outside the range 0 to 1");
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn log_scale_with_a_zero_minimum_is_rejected() {
        let problem = param_problem(with(
            DSP,
            "[[param]]\nid = \"f\"\nname = \"F\"\ntype = \"float\"\nmin = 0.0\nmax = 1.0\ndefault = 0.5\nscale = \"log\"",
        ));

        assert_eq!(problem, "a log scale needs a min above zero, and min is 0");
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn int_parameter_without_a_maximum_is_rejected_naming_the_field() {
        let problem = param_problem(with(
            DSP,
            "[[param]]\nid = \"n\"\nname = \"N\"\ntype = \"int\"\nmin = 0\ndefault = 0",
        ));

        assert_eq!(problem, "a int parameter needs max");
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn enum_default_that_is_not_a_choice_is_rejected_naming_it() {
        let problem = param_problem(with(
            DSP,
            "[[param]]\nid = \"m\"\nname = \"M\"\ntype = \"enum\"\nchoices = [\"a\"]\ndefault = \"b\"",
        ));

        assert_eq!(problem, "default \"b\" is not one of the choices");
    }

    // nornheim: SOFT-6/AC2
    #[test]
    fn unknown_parameter_type_is_rejected_naming_it() {
        let problem = param_problem(with(
            DSP,
            "[[param]]\nid = \"m\"\nname = \"M\"\ntype = \"color\"",
        ));

        assert_eq!(
            problem,
            "type is \"color\"; it must be float, int, bool or enum"
        );
    }

    // nornheim: SOFT-6/AC7
    #[test]
    fn host_before_1_0_loads_a_plugin_of_the_same_version() {
        assert!(ApiVersion::new(0, 1).loads(ApiVersion::new(0, 1)));
    }

    // nornheim: SOFT-6/AC7
    #[test]
    fn host_before_1_0_refuses_a_plugin_of_another_minor_version() {
        assert!(!ApiVersion::new(0, 2).loads(ApiVersion::new(0, 1)));
    }

    // nornheim: SOFT-6/AC7
    #[test]
    fn host_loads_a_plugin_built_against_an_older_minor_version() {
        assert!(ApiVersion::new(1, 3).loads(ApiVersion::new(1, 1)));
    }

    // nornheim: SOFT-6/AC7
    #[test]
    fn host_refuses_a_plugin_built_against_a_newer_minor_version() {
        assert!(!ApiVersion::new(1, 1).loads(ApiVersion::new(1, 2)));
    }

    // nornheim: SOFT-6/AC7
    #[test]
    fn host_refuses_a_plugin_of_another_major_version() {
        assert!(!ApiVersion::new(2, 0).loads(ApiVersion::new(1, 0)));
    }
}
