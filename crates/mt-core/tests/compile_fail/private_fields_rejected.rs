use mt_core::{ConfirmSource, ConfirmedPatch, TagPatch};

fn main() {
    let _ = ConfirmedPatch {
        patch: TagPatch::default(),
        source: ConfirmSource::User,
    };
}
