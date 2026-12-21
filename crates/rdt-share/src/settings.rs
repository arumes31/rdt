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

    pub fn all() -> [Platform; 2] {
        [Platform::X86, Platform::X64]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootSettings {
    pub use_boot_wim: bool,
    pub scratch_space: u32,
    pub include_all_drivers: bool,
    pub include_network_drivers: bool,
    pub include_mass_storage_drivers: bool,
    pub include_video_drivers: bool,
    pub include_system_drivers: bool,
    pub background_file: String,
    pub extra_directory: String,
    pub generate_generic_wim: bool,
    pub generate_generic_iso: bool,
    pub generic_wim_description: String,
    pub generic_iso_name: String,
    pub generate_litertouch_iso: bool,
    pub litertouch_wim_description: String,
    pub litertouch_iso_name: String,
    pub selection_profile: String,
    pub support_uefi: bool,
    pub feature_packs: Vec<String>,
}

impl BootSettings {
    fn defaults(platform: Platform) -> Self {
        let p = platform.as_str();
        BootSettings {
            use_boot_wim: true,
            scratch_space: 32,
            include_all_drivers: false,
            include_network_drivers: true,
            include_mass_storage_drivers: true,
            include_video_drivers: false,
            include_system_drivers: false,
            background_file: String::new(),
            extra_directory: String::new(),
            generate_generic_wim: false,
            generate_generic_iso: false,
            generic_wim_description: format!("Generic Windows PE ({p})"),
            generic_iso_name: format!("Generic_{p}.iso"),
            generate_litertouch_iso: true,
            litertouch_wim_description: format!("Lite Touch Windows PE ({p})"),
            litertouch_iso_name: format!("LiteTouchPE_{p}.iso"),
            selection_profile: "All Drivers and Packages".into(),
            support_uefi: true,
            feature_packs: vec!["winpe-mdac".into()],
        }
    }

    /// Does the boot image include drivers of `class` (an INF `Class` value)?
    pub fn wants_driver_class(&self, class: &str) -> bool {
        if self.include_all_drivers {
            return true;
        }
        match class.to_ascii_lowercase().as_str() {
            "net" => self.include_network_drivers,
            "scsiadapter" | "hdc" | "volume" | "diskdrive" => self.include_mass_storage_drivers,
            "display" => self.include_video_drivers,
            "system" => self.include_system_drivers,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSettings {
    pub skip_wim_split: bool,
    pub support_x86: bool,
    pub support_x64: bool,
    pub unc_path: String,
    pub physical_path: String,
    pub boot_x86: BootSettings,
    pub boot_x64: BootSettings,
}

impl Default for ShareSettings {
    fn default() -> Self {
        ShareSettings {
            skip_wim_split: true,
            support_x86: true,
            support_x64: true,
            unc_path: String::new(),
            physical_path: String::new(),
            boot_x86: BootSettings::defaults(Platform::X86),
            boot_x64: BootSettings::defaults(Platform::X64),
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
    reader.config_mut().trim_text(true);

    let mut settings = ShareSettings::default();
    let mut key: Option<String> = None;
    let mut raw = String::new();

    loop {
        match reader.read_event().map_err(SettingsError::Xml)? {
            Event::Start(el) => {
                key = Some(el.local_name().as_ref().to_string());
                raw.clear();
            }
            Event::Empty(el) => {
                settings.apply(el.local_name().as_ref(), "");
            }
            Event::Text(t) => {
                if key.is_some() {
                    raw.push_str(t.as_ref());
                }
            }
            Event::GeneralRef(r) => {
                // quick-xml splits `&lt;` etc. out of text events; keep the
                // escaped form so one unescape below reconstructs the value.
                if key.is_some() {
                    raw.push('&');
                    raw.push_str(r.as_ref());
                    raw.push(';');
                }
            }
            Event::End(_) => {
                if let Some(k) = key.take() {
                    let value = quick_xml::escape::unescape(&raw).map_err(|e| SettingsError::Msg(e.to_string()))?;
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
            "SkipWimSplit" => self.skip_wim_split = truthy(value),
            "SupportX86" => self.support_x86 = truthy(value),
            "SupportX64" => self.support_x64 = truthy(value),
            "UNCPath" => self.unc_path = value.to_string(),
            "PhysicalPath" => self.physical_path = value.to_string(),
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
        "UseBootWim" => boot.use_boot_wim = truthy(value),
        "ScratchSpace" => boot.scratch_space = value.parse().unwrap_or(boot.scratch_space),
        "IncludeAllDrivers" => boot.include_all_drivers = truthy(value),
        "IncludeNetworkDrivers" => boot.include_network_drivers = truthy(value),
        "IncludeMassStorageDrivers" => boot.include_mass_storage_drivers = truthy(value),
        "IncludeVideoDrivers" => boot.include_video_drivers = truthy(value),
        "IncludeSystemDrivers" => boot.include_system_drivers = truthy(value),
        "BackgroundFile" => boot.background_file = value.to_string(),
        "ExtraDirectory" => boot.extra_directory = value.to_string(),
        "GenerateGenericWIM" => boot.generate_generic_wim = truthy(value),
        "GenerateGenericISO" => boot.generate_generic_iso = truthy(value),
        "GenericWIMDescription" => boot.generic_wim_description = value.to_string(),
        "GenericISOName" => boot.generic_iso_name = value.to_string(),
        "GenerateLiteTouchISO" => boot.generate_litertouch_iso = truthy(value),
        "LiteTouchWIMDescription" => boot.litertouch_wim_description = value.to_string(),
        "LiteTouchISOName" => boot.litertouch_iso_name = value.to_string(),
        "SelectionProfile" => boot.selection_profile = value.to_string(),
        "SupportUEFI" => boot.support_uefi = truthy(value),
        "FeaturePacks" => {
            boot.feature_packs = value
                .split([';', ','])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
        }
        _ => {}
    }
}

fn truthy(value: &str) -> bool {
    value.eq_ignore_ascii_case("true") || value == "1"
}

/// Read a share file, sniffing the BOM the way the ZTIGather does via
/// FileSystemObject: Deployment Workbench writes some `Control\*.ini`
/// files as UTF-16, so a strict UTF-8 read would silently skip them.
pub fn read_text(path: &std::path::Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read: {e}"))?;
    decode_text(bytes)
}

pub fn decode_text(bytes: Vec<u8>) -> Result<String, String> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if rest.len() % 2 != 0 {
            return Err("truncated UTF-16".into());
        }
        return String::from_utf16(&units).map_err(|e| e.to_string());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        if rest.len() % 2 != 0 {
            return Err("truncated UTF-16".into());
        }
        return String::from_utf16(&units).map_err(|e| e.to_string());
    }
    String::from_utf8(bytes).map_err(|e| format!("not valid UTF-8: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAB: &str = include_str!("../tests/data/Settings.xml");

    #[test]
    fn parses_lab_settings() {
        let s = parse_settings(LAB).unwrap();
        assert!(s.skip_wim_split);
        assert!(s.support_x86 && s.support_x64);
        assert_eq!(s.boot_x86.scratch_space, 32);
        assert!(s.boot_x64.include_network_drivers);
        assert!(s.boot_x64.include_mass_storage_drivers);
        assert!(!s.boot_x64.include_video_drivers);
        assert!(!s.boot_x64.include_all_drivers);
        assert!(s.boot_x64.generate_litertouch_iso);
        assert!(!s.boot_x64.generate_generic_iso);
        assert_eq!(s.boot_x64.selection_profile, "Field units");
        assert_eq!(s.boot_x64.litertouch_iso_name, "field.iso");
        assert!(s.boot_x64.support_uefi);
        assert_eq!(s.boot_x64.feature_packs, ["winpe-mdac"]);
    }

    #[test]
    fn overrides_and_defaults_coexist() {
        let xml = r#"<Settings>
            <Boot.x64.ScratchSpace>128</Boot.x64.ScratchSpace>
            <Boot.x64.IncludeAllDrivers>True</Boot.x64.IncludeAllDrivers>
            <Boot.x64.FeaturePacks>winpe-mdac; winpe-wmi</Boot.x64.FeaturePacks>
            <UNCPath>\\srv\share$</UNCPath>
        </Settings>"#;
        let s = parse_settings(xml).unwrap();
        assert_eq!(s.boot_x64.scratch_space, 128);
        assert!(s.boot_x64.include_all_drivers);
        assert_eq!(s.boot_x64.feature_packs, ["winpe-mdac", "winpe-wmi"]);
        assert_eq!(s.unc_path, "\\\\srv\\share$");
        // Missing x86 block keeps defaults.
        assert_eq!(s.boot_x86.litertouch_iso_name, "LiteTouchPE_x86.iso");
    }

    #[test]
    fn decodes_entities_in_values() {
        let xml = r#"<Settings><Boot.x64.BackgroundFile>a&amp;b.bmp</Boot.x64.BackgroundFile></Settings>"#;
        let s = parse_settings(xml).unwrap();
        assert_eq!(s.boot_x64.background_file, "a&b.bmp");
    }

    #[test]
    fn driver_class_filter_follows_flags() {
        let mut b = BootSettings::defaults(Platform::X64);
        assert!(b.wants_driver_class("Net"));
        assert!(b.wants_driver_class("SCSIAdapter"));
        assert!(!b.wants_driver_class("Display"));
        b.include_video_drivers = true;
        assert!(b.wants_driver_class("Display"));
        b.include_all_drivers = true;
        assert!(b.wants_driver_class("Anything"));
    }
}
