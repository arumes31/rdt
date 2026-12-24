//! Which sites get an application or a task sequence: `<Sites>` in its catalog entry.

use super::*;
use rdt_share::tools::sites::{Release, ALL, ELEMENT};

/// As the API has it: empty for the main share only, `all`, or IDs of sites.
pub(super) fn parse(list: &[String]) -> Result<Release> {
    let release = Release::parse(&list.join(","));
    let id = |id: &String| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit());
    match release.ids().iter().find(|text| *text != ALL && !id(text)) {
        Some(wrong) => Err(Error::Invalid(format!("'{wrong}' is not the ID of a site"))),
        None => Ok(release),
    }
}

pub(super) fn of(element: &Element) -> Release {
    Release::parse(&element.child_text(ELEMENT))
}

pub(super) fn set(element: &mut Element, release: &Release) {
    let text = release.ids().join(",");
    let list = if text.is_empty() { vec![] } else { vec![text] };
    element.set_child_list(ELEMENT, &list);
}

impl Share {
    /// Give these entries to `sites`, or with `add` to these sites too. One transaction for both catalogs.
    pub(crate) fn release(&self, guids: &[String], ids: &[String], sites: &[String], add: bool) -> Result<()> {
        let wanted = parse(sites)?;
        self.change_releases(|kind, element| {
            let named = match kind {
                "application" => {
                    let key = guid_key(element.attr("guid").unwrap_or_default());
                    guids.iter().any(|guid| guid_key(guid) == key)
                }
                _ => {
                    let own = element.child_text("ID");
                    ids.iter().any(|id| id.eq_ignore_ascii_case(&own))
                }
            };
            named.then(|| match add {
                true => Release::parse(&[of(element).ids(), wanted.ids()].concat().join(",")),
                false => wanted.clone(),
            })
        })
        .and_then(|found| match found < guids.len() + ids.len() {
            true => Err(Error::NotFound(
                "one of the selected entries is not in the catalog any more".into(),
            )),
            false => Ok(()),
        })
    }

    /// The sites of one application, none when it is not there.
    pub(crate) fn application_sites(&self, guid: &str) -> Result<Vec<String>> {
        let all = self.applications()?.into_iter();
        let mut found = all.filter(|app| guid_key(&app.guid) == guid_key(guid));
        Ok(found.next().map(|app| app.sites).unwrap_or_default())
    }

    /// A site was removed: nothing names it any more.
    pub(crate) fn forget_site(&self, site: &str) -> Result<()> {
        self.change_releases(|_, element| match of(element) {
            Release::Only(ids) if ids.contains(site) => {
                let left: Vec<String> = ids.into_iter().filter(|id| id != site).collect();
                Some(Release::parse(&left.join(",")))
            }
            _ => None,
        })
        .map(drop)
    }

    /// Returns how many entries `change` named. Nothing is written unless something differs.
    fn change_releases(&self, change: impl Fn(&str, &Element) -> Option<Release>) -> Result<usize> {
        let mut found = 0;
        let mut files = Vec::new();
        for (file, root, kind) in [
            ("Applications.xml", "applications", "application"),
            (TS_INDEX, "taskSequences", "ts"),
        ] {
            let mut doc = self.load_doc(file, root)?;
            let mut differs = false;
            for node in &mut doc.children {
                let Node::Element(element) = node else { continue };
                let Some(new) = (element.name == kind).then(|| change(kind, element)).flatten() else {
                    continue;
                };
                found += 1;
                if new != of(element) {
                    set(element, &new);
                    differs = true;
                }
            }
            if differs {
                files.push((self.control_path(file), doc.write()));
            }
        }
        if !files.is_empty() {
            let changes: Vec<_> = files
                .iter()
                .map(|(path, text)| (path.as_path(), Some(text.as_bytes())))
                .collect();
            self.write_control(&changes)?;
        }
        Ok(found)
    }
}
