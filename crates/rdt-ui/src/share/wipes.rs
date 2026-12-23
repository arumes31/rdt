//! The task sequence of a secure wipe. It holds one step and never one of a deployment.

use super::*;

const ID: &str = "SECURE-WIPE";
/// Step type of the engine's `Invoke-RdtSecureWipe`.
const STEP: &str = "RDTSecureWipe";

impl Share {
    pub(crate) fn create_wipe_sequence(&self) -> Result<String> {
        let mut doc = self.load_doc(TS_INDEX, "taskSequences")?;
        if doc
            .children_named("ts")
            .any(|e| e.child_text("ID").eq_ignore_ascii_case(ID))
        {
            return Err(Error::Conflict(format!("the task sequence {ID} exists already")));
        }
        let name = "Secure wipe with certificate";
        let description =
            "Erases every internal disk of a PC that is being retired. Starts only after an approval at the PC.";
        let body = format!(
            "<?xml version=\"1.0\"?>\r\n<sequence version=\"3.00\" name=\"{name}\" description=\"{description}\">\r\n  \
             <step type=\"{STEP}\" name=\"Erase all internal disks\" disable=\"false\" continueOnError=\"false\" successCodeList=\"0\" description=\"\" runIn=\"WinPE\">\r\n    \
             <action>{STEP}</action>\r\n  </step>\r\n</sequence>\r\n"
        );
        let mut entry = Element::new("ts");
        entry.set_attr("guid", &new_guid());
        entry.set_attr("enable", "True");
        entry.set_attr("hide", "False");
        for (field, value) in [
            ("Name", name),
            ("Comments", description),
            ("ID", ID),
            ("Version", "1.0"),
            ("SupportedPlatform", "x64"),
        ] {
            push_child(&mut entry, field, value);
        }
        doc.children.push(Node::Element(entry));
        self.write_control(&[
            (&self.ts_body_path(ID)?, Some(body.as_bytes())),
            (&self.control_path(TS_INDEX), Some(doc.write().as_bytes())),
        ])?;
        Ok(ID.into())
    }
}

/// A sequence with a wipe step has no other step. The engine refuses to run one that does.
pub(super) fn check_alone(sequence: &rdt_core::ts::model::TaskSequence) -> Result<()> {
    use rdt_core::ts::model::Node as Item;
    fn count(nodes: &[Item]) -> (usize, usize) {
        nodes.iter().fold((0, 0), |(wipes, all), node| match node {
            Item::Group(group) => {
                let (w, a) = count(&group.nodes);
                (wipes + w, all + a)
            }
            Item::Step(step) => (wipes + usize::from(step.step_type.as_deref() == Some(STEP)), all + 1),
        })
    }
    let (wipes, all) = count(&sequence.nodes);
    if wipes > 0 && wipes < all {
        return Err(Error::Invalid(
            "a secure wipe cannot share a task sequence with other steps: it would erase PCs that are being deployed"
                .into(),
        ));
    }
    Ok(())
}
