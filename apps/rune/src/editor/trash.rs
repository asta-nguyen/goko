//! Move a file or folder to the system Trash (the Recycle Bin on Windows),
//! where it can be put back, through Rune's `Tx::trash_paths`: `NSFileManager`
//! on macOS, `IFileOperation` on Windows, and the FreeDesktop Trash (or its
//! portal) on Linux. Rune never falls back to deleting for good.
//!
//! The backend worker checks the path against the checkout
//! (`Req::TrashPath` → `ReplyData::TrashEntry`); the reply's update then
//! hands the queued targets to Rune, whose answer lands in
//! `EditorState::trash_finished`.

use std::path::PathBuf;

use rune::Tx;

use crate::State;

/// One checked trash target.
#[derive(Clone, Debug)]
pub struct Queued {
    /// Checkout-relative path, as the Files tree names it.
    pub path: String,
    /// The absolute path the worker checked.
    pub entry: PathBuf,
    /// Checkout the request ran against.
    pub checkout_key: Option<String>,
}

/// Start every queued trash; runs right after a backend reply is applied.
pub fn run_queued(s: &mut State, tx: &mut Tx) {
    let queued = std::mem::take(&mut s.editor.trash_queue);
    for Queued {
        path,
        entry,
        checkout_key,
    } in queued
    {
        let (done_path, done_key) = (path.clone(), checkout_key.clone());
        let refused = tx.trash_paths([&entry], move |s: &mut State, result, _tx| {
            s.editor.trash_finished(
                &done_path,
                done_key.as_deref(),
                result.map_err(|e| format!("cannot move to the Trash: {e}")),
            );
        });
        if let Err(e) = refused {
            s.editor.trash_finished(
                &path,
                checkout_key.as_deref(),
                Err(format!("cannot move to the Trash: {e}")),
            );
        }
    }
}
