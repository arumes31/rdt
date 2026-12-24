//! `rdt check`: rules, sequences and references. Needs only the `Control` folder, no network and no
//! Windows, so it runs where the rules are kept, for example in a build pipeline.

use super::cases::{self, Case};
use super::catalog::{check_other_xml, Catalog};
use super::{lint, references, rules, sites, Finding};
use std::io;
use std::path::Path;

pub fn check(share: &Path, cases: &[Case]) -> io::Result<Vec<Finding>> {
    let catalog = Catalog::load(share)?;
    let mut findings = inspect(share, &catalog)?;
    cases::check(&catalog, cases, &mut findings);
    findings.sort();
    Ok(findings)
}

/// What both `check` and `doctor` look at.
pub(super) fn inspect(share: &Path, catalog: &Catalog) -> io::Result<Vec<Finding>> {
    let mut findings = catalog.broken.clone();
    check_other_xml(share, &mut findings)?;
    rules::check("CustomSettings.ini", &catalog.rules, &catalog.bootstrap, &mut findings);
    // Offline media and a share that is only used from its server have none.
    if !catalog.bootstrap.is_empty() {
        rules::check("Bootstrap.ini", &catalog.bootstrap, "", &mut findings);
    }
    references::check(catalog, &mut findings);
    sites::check(catalog, &mut findings);
    for sequence in &catalog.sequences {
        let Some(xml) = &sequence.xml else { continue };
        for hit in lint::lint(xml, &sequence.ignore)? {
            findings.push(
                Finding::new(
                    hit.severity,
                    hit.rule,
                    format!("task sequence {}, step '{}'", sequence.id, hit.step),
                    hit.title,
                )
                .fix(hit.explanation),
            );
        }
    }
    findings.sort();
    findings.dedup();
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed};
    use super::super::{count, Severity};
    use super::*;

    #[test]
    fn a_good_share_passes_and_each_part_reports() {
        let dir = tempfile::tempdir().unwrap();
        testing::share(dir.path());
        assert_eq!(check(dir.path(), &[]).unwrap(), []);
        seed(
            dir.path(),
            &[
                (
                    "Control/W11/TS.xml",
                    &testing::sequence(r#"<step name="Second disk" type="SMS_TaskSequence_PartitionDiskAction"/>"#),
                ),
                ("Control/W11/Unattend.xml", "<unattend"),
                (
                    "Control/CustomSettings.ini",
                    "[Settings]\nPriority=Default\n[Default]\nTaskSequenceID=X\n",
                ),
            ],
        );
        let found = check(dir.path(), &[]).unwrap();
        let ids: Vec<_> = found.iter().map(|f| f.id).collect();
        assert_eq!(
            ids,
            ["disk-after-image", "sequence-unknown", "wrong-phase", "xml-invalid"]
        );
        assert_eq!(count(&found, Severity::Error), 4);
        // An exemption in the catalog silences one rule of one sequence.
        seed(
            dir.path(),
            &[(
                "Control/TaskSequences.xml",
                r#"<tss><ts guid="{4}"><Name>Windows 11</Name><ID>W11</ID><LintIgnore>disk-after-image</LintIgnore><LintIgnore>wrong-phase</LintIgnore></ts></tss>"#,
            )],
        );
        assert_eq!(check(dir.path(), &[]).unwrap().len(), 2);
    }
}
