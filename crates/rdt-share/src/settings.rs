//! `Control\Settings.xml`: deployment-share settings, including the
//! `Boot.<platform>.*` WinPE profile consumed by boot-image generation.

use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    X86,
    X64,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::X86 => "x86",
            Platform::X64 => "x64",
        }
    }

    /// Folder name used by the ADK (`amd64`, not `x64`).
    pub fn adk_dir(self) -> &'static str {
        match self {
            Platform::X86 => "x86",
            Platform::X64 => "amd64",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootSettings {
    pub scratch_space: u32,
    pub support_uefi: bool,
}

/// What RDT uses of the file. The Deployment Workbench writes many more keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSettings {
    pub unc_path: String,
    pub boot_x86: BootSettings,
    pub boot_x64: BootSettings,
}

impl Default for ShareSettings {
    fn default() -> Self {
        let boot = |scratch_space| BootSettings {
            scratch_space,
            support_uefi: true,
        };
        ShareSettings {
            unc_path: String::new(),
            boot_x86: boot(32),
            boot_x64: boot(128),
        }
    }
}

impl ShareSettings {
    pub fn boot(&self, platform: Platform) -> &BootSettings {
        match platform {
            Platform::X86 => &self.boot_x86,
            Platform::X64 => &self.boot_x64,
        }
    }
}

#[derive(Debug)]
pub enum SettingsError {
    Xml(quick_xml::Error),
    Msg(String),
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingsError::Xml(e) => write!(f, "xml: {e}"),
            SettingsError::Msg(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for SettingsError {}

/// Parse `Settings.xml`. Unknown keys are ignored; missing keys keep legacy
/// defaults, so older/newer shares still load.
pub fn parse_settings(xml: &str) -> Result<ShareSettings, SettingsError> {
    let mut reader = Reader::from_str(xml);

    let mut settings = ShareSettings::default();
    let mut key: Option<String> = None;
    let mut value = String::new();

    loop {
        match reader.read_event().map_err(SettingsError::Xml)? {
            Event::Start(el) => {
                key = Some(el.local_name().as_ref().to_string());
                value.clear();
            }
            Event::Empty(el) => {
                settings.apply(el.local_name().as_ref(), "");
            }
            Event::Text(t) => {
                if key.is_some() {
                    value.push_str(t.as_ref());
                }
            }
            Event::CData(c) => {
                if key.is_some() {
                    value.push_str(c.as_ref());
                }
            }
            Event::GeneralRef(r) => {
                if key.is_some() {
                    match r.resolve_char_ref().map_err(SettingsError::Xml)? {
                        Some(ch) => value.push(ch),
                        None => match quick_xml::escape::resolve_xml_entity(&r) {
                            Some(decoded) => value.push_str(decoded),
                            None => return Err(SettingsError::Msg(format!("unknown entity &{};", &*r))),
                        },
                    }
                }
            }
            Event::End(_) => {
                if let Some(k) = key.take() {
                    settings.apply(&k, value.trim());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(settings)
}

impl ShareSettings {
    fn apply(&mut self, key: &str, value: &str) {
        match key {
            "UNCPath" => self.unc_path = value.to_string(),
            _ => {
                if let Some(field) = key.strip_prefix("Boot.x86.") {
                    apply_boot(&mut self.boot_x86, field, value);
                } else if let Some(field) = key.strip_prefix("Boot.x64.") {
                    apply_boot(&mut self.boot_x64, field, value);
                }
            }
        }
    }
}

fn apply_boot(boot: &mut BootSettings, field: &str, value: &str) {
    match field {
        "ScratchSpace" => boot.scratch_space = value.parse().unwrap_or(boot.scratch_space),
        "SupportUEFI" => boot.support_uefi = truthy(value),
        _ => {}
    }
}

fn truthy(value: &str) -> bool {
    value.eq_ignore_ascii_case("true") || value == "1"
}

/// Read a share file, sniffing the BOM the way the ZTIGather does via
/// FileSystemObject: Deployment Workbench writes some `Control\*.ini`
/// files as UTF-16, so a strict UTF-8 read would silently skip them.
pub fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    decode_text(bytes)
}

pub fn decode_text(bytes: Vec<u8>) -> std::io::Result<String> {
    let invalid = |msg: String| std::io::Error::new(std::io::ErrorKind::InvalidData, msg);
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        if rest.len() % 2 != 0 {
            return Err(invalid("truncated UTF-16".into()));
        }
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units).map_err(|e| invalid(e.to_string()));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        if rest.len() % 2 != 0 {
            return Err(invalid("truncated UTF-16".into()));
        }
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16(&units).map_err(|e| invalid(e.to_string()));
    }
    String::from_utf8(bytes).map_err(|e| invalid(format!("not valid UTF-8: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_the_deployment_workbench_is_read_and_missing_keys_have_defaults() {
        let s = parse_settings(include_str!("../tests/data/Settings.xml")).unwrap();
        assert_eq!((s.boot_x86.scratch_space, s.boot_x64.scratch_space), (64, 128));
        assert!(!s.boot_x86.support_uefi && s.boot_x64.support_uefi);
        assert_eq!(s.unc_path, r"\\srv\share$");
    }

    #[test]
    fn decodes_entities_spaces_and_cdata_in_values() {
        let xml = r#"<Settings><UNCPath>\\srv\a &amp; <![CDATA[b&c$]]></UNCPath></Settings>"#;
        let s = parse_settings(xml).unwrap();
        assert_eq!(s.unc_path, r"\\srv\a & b&c$");
    }
}
