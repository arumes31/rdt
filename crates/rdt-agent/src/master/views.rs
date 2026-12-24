//! The share as each site may see it: which files, and the catalogs without what is not for this site.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use rdt_share::tools::catalog::{Catalog, Item, Kind};
use rdt_share::tools::sites::View;
use serde::Serialize;

use super::index::Index;
use crate::util::sha256;

/// What a site gets besides rules, scripts, tools and drivers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Received {
    pub applications: Vec<String>,
    pub sequences: Vec<String>,
    pub systems: Vec<String>,
    /// All of it together, when a deployment asked for everything.
    pub bytes: u64,
}

pub struct SiteView {
    view: View,
    /// Goes into the name of the index: with another one the agent takes over the whole list anew.
    pub name: String,
    /// Hash and content of the catalogs, by path in lower case.
    catalogs: HashMap<String, (String, Vec<u8>)>,
    pub received: Received,
}

impl SiteView {
    pub(super) fn new(share: &Path, catalog: &Catalog, site: &str, files: &[(String, u64)]) -> io::Result<Self> {
        let mut view = View::new(share, catalog, site, files)?;
        let named = |kind: Kind, wanted: &dyn Fn(&Item) -> bool| -> Vec<String> {
            let items = catalog.items(kind).iter().filter(|item| wanted(item));
            items.map(|item| item.name.clone()).collect()
        };
        let content = |path: &str| {
            let top = path.split('/').next().unwrap_or_default();
            ["applications", "operating systems"]
                .iter()
                .any(|t| top.eq_ignore_ascii_case(t))
        };
        let received = Received {
            applications: named(Kind::Application, &|a| view.allowed.applications.contains(&a.guid)),
            sequences: named(Kind::Sequence, &|s| {
                view.allowed.sequences.contains(&s.id.to_lowercase())
            }),
            systems: named(Kind::System, &|s| view.allowed.systems.contains(&s.guid)),
            bytes: files
                .iter()
                .filter(|(path, _)| content(path) && view.shows(path))
                .map(|(_, size)| size)
                .sum(),
        };
        let catalogs = std::mem::take(&mut view.catalogs);
        Ok(SiteView {
            name: sha256(view.identity().as_bytes())[..16].to_string(),
            catalogs: catalogs
                .into_iter()
                .map(|(path, bytes)| (path, (sha256(&bytes), bytes)))
                .collect(),
            view,
            received,
        })
    }

    pub fn shows(&self, path: &str) -> bool {
        self.view.shows(path)
    }

    /// The catalog at this path as the site gets it: hash and size.
    pub fn catalog(&self, path: &str) -> Option<(&str, u64)> {
        let (hash, bytes) = self.catalogs.get(&path.to_lowercase())?;
        Some((hash, bytes.len() as u64))
    }

    pub fn catalog_bytes(&self, hash: &str) -> Option<&[u8]> {
        let mut all = self.catalogs.values();
        all.find(|(own, _)| own == hash).map(|(_, bytes)| bytes.as_slice())
    }
}

#[derive(Default)]
struct State {
    generation: u64,
    catalog: Option<Arc<Catalog>>,
    views: HashMap<String, Arc<SiteView>>,
    /// Of the generation before.
    last: HashMap<String, Arc<SiteView>>,
}

/// Made when an agent or the console asks, and kept while the index stays the same.
#[derive(Default)]
pub struct Views(Mutex<State>);

impl Views {
    pub fn get(&self, index: &Mutex<Index>, share: &Path, site: &str) -> io::Result<Arc<SiteView>> {
        let index = || index.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = index().generation()?;
        if state.generation != generation || state.catalog.is_none() {
            state.catalog = Some(Arc::new(Catalog::load(share)?));
            state.generation = generation;
            let old = std::mem::take(&mut state.views);
            state.last.extend(old);
        }
        if let Some(view) = state.views.get(site) {
            return Ok(view.clone());
        }
        let catalog = state.catalog.clone().expect("loaded above");
        let files = index().files()?;
        let view = match SiteView::new(share, &catalog, site, &files) {
            Ok(view) => Arc::new(view),
            // A damaged catalog releases nothing and hides nothing: the site stays as it is.
            Err(error) => match state.last.get(site) {
                Some(last) => {
                    eprintln!("rdt: site agents: the sites keep the catalogs they have: {error}");
                    last.clone()
                }
                None => return Err(error),
            },
        };
        state.last.remove(site);
        state.views.insert(site.to_string(), view.clone());
        Ok(view)
    }

    pub fn forget(&self, site: &str) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.views.remove(site);
        state.last.remove(site);
    }
}
