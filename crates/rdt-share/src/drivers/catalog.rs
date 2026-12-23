//! Reads the driver pack catalogs of Lenovo, Dell and HP.

use std::collections::HashMap;

use quick_xml::events::Event;
use quick_xml::Reader;

use super::{DriverPack, Vendor};

/// The driver packs (`<SCCM>` entries) of every model in Lenovo's catalog
/// that lists `machine_type` (the first four characters of the model, e.g.
/// `21CB`). BIOS and HSA entries are not driver packs and are skipped.
pub fn lenovo_packs(catalog: &str, machine_type: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
    let mut reader = Reader::from_str(catalog.trim_start_matches('\u{feff}'));
    let wanted = machine_type.trim().to_ascii_uppercase();

    let mut packs = Vec::new();
    let mut model = String::new();
    let mut model_packs: Vec<DriverPack> = Vec::new();
    let mut matches = false;
    let mut element = String::new();
    let mut text = String::new();
    let mut pending: Option<DriverPack> = None;

    loop {
        match reader.read_event()? {
            Event::Start(el) => {
                element = el.local_name().as_ref().to_string();
                text.clear();
                match element.as_str() {
                    "Model" => {
                        model = attr(&el, "name");
                        model_packs.clear();
                        matches = false;
                    }
                    "SCCM" => {
                        pending = Some(DriverPack {
                            model: model.clone(),
                            os: attr(&el, "os"),
                            release: attr(&el, "version"),
                            date: attr(&el, "date"),
                            url: String::new(),
                            sha256: attr(&el, "crc").to_ascii_lowercase(),
                        })
                    }
                    _ => {}
                }
            }
            Event::Text(t) => text.push_str(&t),
            Event::CData(c) => text.push_str(&c),
            Event::GeneralRef(r) => match r.resolve_char_ref()? {
                Some(c) => text.push(c),
                None => match quick_xml::escape::resolve_xml_entity(&r) {
                    Some(decoded) => text.push_str(decoded),
                    None => text.push_str(&format!("&{};", &*r)),
                },
            },
            Event::End(el) => match el.local_name().as_ref() {
                "Type" => {
                    if text.trim().eq_ignore_ascii_case(&wanted) {
                        matches = true;
                    }
                    text.clear();
                    element.clear();
                }
                "SCCM" => {
                    if let Some(mut pack) = pending.take() {
                        pack.url = text.trim().to_string();
                        model_packs.push(pack);
                    }
                    text.clear();
                    element.clear();
                }
                "Model" => {
                    if matches {
                        packs.append(&mut model_packs);
                    }
                    text.clear();
                    element.clear();
                }
                _ => {
                    text.clear();
                    element.clear();
                }
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(packs)
}

/// Attribute `name` of an element, unescaped, or "".
fn attr(el: &quick_xml::events::BytesStart, name: &str) -> String {
    el.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(|a| {
            a.normalized_value(quick_xml::XmlVersion::Explicit1_0)
                .map(|v| v.into_owned())
                .unwrap_or_else(|_| a.value.to_string())
        })
        .unwrap_or_default()
}

/// The packs of Dell's `DriverPackCatalog.xml` that list the system SKU
/// `sku` (the `systemID` of a supported model), one per x64 Windows 10/11 OS
/// the pack supports. Dell packs are not per release (`*`).
pub fn dell_packs(catalog: &str, sku: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
    let mut reader = Reader::from_str(catalog.trim_start_matches('\u{feff}'));
    reader.config_mut().trim_text(true);
    let wanted = sku.trim().to_ascii_uppercase();

    let mut packs = Vec::new();
    let mut base: Option<DriverPack> = None;
    let mut oses: Vec<&str> = Vec::new();
    let mut matches = false;
    let mut in_metadata = false;
    let mut in_sha256 = false;
    loop {
        match reader.read_event()? {
            Event::Start(el) => match el.local_name().as_ref() {
                "DriverPackage" => {
                    let path = attr(&el, "path");
                    let path = path.trim().trim_start_matches('/');
                    base = (!path.is_empty()).then(|| {
                        let date = attr(&el, "dateTime");
                        DriverPack {
                            model: String::new(),
                            os: String::new(),
                            release: "*".into(),
                            date: date.get(..10).unwrap_or(&date).to_string(),
                            url: format!("https://downloads.dell.com/{path}"),
                            sha256: String::new(),
                        }
                    });
                    oses.clear();
                    matches = false;
                    in_metadata = false;
                    in_sha256 = false;
                }
                "OperatingSystem" if attr(&el, "osArch").eq_ignore_ascii_case("x64") => {
                    match attr(&el, "osCode").as_str() {
                        "Windows11" => oses.push("win11"),
                        "Windows10" => oses.push("win10"),
                        _ => {}
                    }
                }
                "Model" if attr(&el, "systemID").trim().eq_ignore_ascii_case(&wanted) => {
                    matches = true;
                    if let Some(b) = base.as_mut() {
                        b.model = attr(&el, "name");
                    }
                }
                // Only Start enters a block; self-closing tags emit no End event.
                "DriverPackMetadataInfo" => in_metadata = true,
                // the pack's own hash; the metadata XML has its own Cryptography block
                "Hash" => in_sha256 = !in_metadata && attr(&el, "algorithm").eq_ignore_ascii_case("SHA256"),
                _ => {}
            },
            Event::Empty(el) => match el.local_name().as_ref() {
                "OperatingSystem" if attr(&el, "osArch").eq_ignore_ascii_case("x64") => {
                    match attr(&el, "osCode").as_str() {
                        "Windows11" => oses.push("win11"),
                        "Windows10" => oses.push("win10"),
                        _ => {}
                    }
                }
                "Model" if attr(&el, "systemID").trim().eq_ignore_ascii_case(&wanted) => {
                    matches = true;
                    if let Some(b) = base.as_mut() {
                        b.model = attr(&el, "name");
                    }
                }
                _ => {}
            },
            Event::Text(t) if in_sha256 => {
                if let Some(b) = base.as_mut() {
                    b.sha256 = t.as_ref().trim().to_ascii_lowercase();
                }
            }
            Event::End(el) => match el.local_name().as_ref() {
                "Hash" => in_sha256 = false,
                "DriverPackMetadataInfo" => in_metadata = false,
                "DriverPackage" => {
                    if let (true, Some(b)) = (matches, base.take()) {
                        packs.extend(oses.iter().map(|os| DriverPack {
                            os: os.to_string(),
                            ..b.clone()
                        }));
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(packs)
}

/// `6/22/2026 12:00:00 AM` -> `2026-06-22`.
fn us_date(date: &str) -> String {
    let mut parts = date.split_whitespace().next().unwrap_or("").split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(m), Some(d), Some(y)) => format!("{y}-{m:0>2}-{d:0>2}"),
        _ => date.to_string(),
    }
}

/// The packs of HP's `HPClientDriverPackCatalog.xml` for the baseboard
/// product `product` (one of the comma-separated `SystemId`s of a
/// `ProductOSDriverPack`), joined with their `SoftPaq` for URL and SHA-256.
pub fn hp_packs(catalog: &str, product: &str) -> Result<Vec<DriverPack>, quick_xml::Error> {
    // No reader trimming: it would also cut the spaces around an `&amp;` inside a value.
    let mut reader = Reader::from_str(catalog.trim_start_matches('\u{feff}'));
    let wanted = product.trim();

    let mut softpaqs: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut products: Vec<HashMap<String, String>> = Vec::new();
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut element = String::new();
    // quick_xml splits `a&amp;b` into Text, GeneralRef and Text events.
    let mut text = String::new();
    loop {
        match reader.read_event()? {
            Event::Start(el) => {
                element = el.local_name().as_ref().to_string();
                text.clear();
                if element == "SoftPaq" || element == "ProductOSDriverPack" {
                    fields.clear();
                }
            }
            Event::Text(t) => text.push_str(&t),
            Event::GeneralRef(r) => match r.resolve_char_ref()? {
                Some(c) => text.push(c),
                None => match quick_xml::escape::resolve_xml_entity(&r) {
                    Some(decoded) => text.push_str(decoded),
                    None => text.push_str(&format!("&{};", &*r)),
                },
            },
            Event::End(el) => {
                if el.local_name().as_ref() == element
                    && matches!(
                        element.as_str(),
                        "Id" | "DateReleased" | "Url" | "SHA256" | "SystemId" | "OSName" | "SoftPaqId" | "SystemName"
                    )
                {
                    fields.insert(element.clone(), text.trim().to_string());
                }
                text.clear();
                match el.local_name().as_ref() {
                    "SoftPaq" => {
                        let f = std::mem::take(&mut fields);
                        softpaqs.insert(f.get("Id").cloned().unwrap_or_default(), f);
                    }
                    "ProductOSDriverPack" => {
                        let ids = fields.get("SystemId").map(String::as_str).unwrap_or("");
                        if ids.split(',').any(|id| id.trim().eq_ignore_ascii_case(wanted)) {
                            products.push(std::mem::take(&mut fields));
                        }
                    }
                    _ => {}
                }
                element.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let get = |m: &HashMap<String, String>, k: &str| m.get(k).cloned().unwrap_or_default();
    let mut packs = Vec::new();
    for p in &products {
        // `Windows 11 64-bit, 24H2`; IoT/LTSC names have another shape and are skipped
        let os_name = get(p, "OSName");
        let (os, release) = match os_name.split_once(" 64-bit, ") {
            Some(("Windows 11", r)) => ("win11", r),
            Some(("Windows 10", r)) => ("win10", r),
            _ => continue,
        };
        let Some(sp) = softpaqs.get(&get(p, "SoftPaqId")) else {
            continue;
        };
        packs.push(DriverPack {
            model: get(p, "SystemName"),
            os: os.into(),
            release: release.trim().into(),
            date: us_date(&get(sp, "DateReleased")),
            url: get(sp, "Url"),
            sha256: get(sp, "SHA256").to_ascii_lowercase(),
        });
    }
    Ok(packs)
}

/// Every model of the catalog as (key, name), for a PC that is known by its name only.
pub fn models(vendor: Vendor, catalog: &str) -> Result<Vec<(String, String)>, quick_xml::Error> {
    let mut reader = Reader::from_str(catalog.trim_start_matches('\u{feff}'));
    let mut found = Vec::new();
    let (mut name, mut ids, mut text) = (String::new(), Vec::new(), String::new());
    loop {
        match reader.read_event()? {
            Event::Start(el) => {
                text.clear();
                if el.local_name().as_ref() == "Model" {
                    match vendor {
                        Vendor::Dell => found.push((attr(&el, "systemID"), attr(&el, "name"))),
                        _ => name = attr(&el, "name"),
                    }
                }
            }
            Event::Empty(el) if vendor == Vendor::Dell && el.local_name().as_ref() == "Model" => {
                found.push((attr(&el, "systemID"), attr(&el, "name")));
            }
            Event::Text(t) => text.push_str(&t),
            Event::GeneralRef(r) => match r.resolve_char_ref()? {
                Some(c) => text.push(c),
                None => text.push_str(quick_xml::escape::resolve_xml_entity(&r).unwrap_or_default()),
            },
            Event::End(el) => {
                match (vendor, el.local_name().as_ref()) {
                    (Vendor::Lenovo, "Type") => found.push((text.trim().to_string(), name.clone())),
                    (Vendor::Hp, "SystemId") => ids = text.split(',').map(|id| id.trim().to_string()).collect(),
                    (Vendor::Hp, "SystemName") => name = text.trim().to_string(),
                    (Vendor::Hp, "ProductOSDriverPack") => {
                        found.extend(ids.drain(..).map(|id| (id, name.clone())));
                    }
                    _ => {}
                }
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    for (key, name) in &mut found {
        *key = key.trim().to_ascii_uppercase();
        *name = name.trim().to_string();
    }
    found.retain(|(key, name)| !key.is_empty() && !name.is_empty());
    found.sort();
    found.dedup();
    Ok(found)
}
