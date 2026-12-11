//! Shared chat and terminal URI handling; local files stay in registered checkouts.

use std::path::PathBuf;

use rune::{Color, El, Link, LinkPaint, Span, Tx};

use crate::State;
use crate::theme::{self, T12};

pub(super) fn plain_text(text: &str, color: Color, accent: Color) -> El {
    let links = rune_kit::markdown::file_uris(text);
    let mut view = theme::txt(text, T12, color)
        .w_full()
        .wrap()
        .selectable(true);
    if links.is_empty() {
        return view;
    }
    view = view.spans(
        links
            .iter()
            .map(|(range, _)| Span {
                color: Some(accent),
                underline: Some(accent),
                ..Span::new(range.start, range.end)
            })
            .collect::<Vec<_>>(),
    );
    for (range, url) in links {
        view = view
            .link(Link::new(range, url).hover(LinkPaint::new().color(accent).underline(accent)));
    }
    view.on_link(open)
}

pub(crate) fn open(s: &mut State, url: &str, tx: &mut Tx) {
    if url.starts_with("file://") {
        open_file(s, url, tx);
    } else if url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("mailto:")
    {
        crate::panes::open_url(url);
    } else {
        s.notice = Some("This chat link cannot be opened.".into());
    }
}

fn open_file(s: &mut State, url: &str, tx: &mut Tx) {
    let Ok(file) = app_core::lsp::file_uri_to_path(url) else {
        s.notice = Some("This file link is not a local path.".into());
        return;
    };
    let roots = s
        .editor
        .project_id
        .as_ref()
        .zip(s.editor.checkout.as_ref())
        .map(|(id, checkout)| vec![(id.clone(), checkout.clone())])
        .unwrap_or_default()
        .into_iter()
        .chain(s.editor.projects.iter().map(|project| {
            (
                project.project.id.clone(),
                PathBuf::from(&project.project.root),
            )
        }))
        .chain(
            s.editor
                .sidebar_worktrees
                .iter()
                .flat_map(|(project_id, entry)| {
                    entry
                        .list
                        .iter()
                        .flat_map(|list| list.worktrees.iter())
                        .filter(|worktree| !worktree.missing)
                        .map(|worktree| (project_id.clone(), PathBuf::from(&worktree.path)))
                }),
        );
    let candidate = roots
        .filter_map(|(id, root)| {
            let rel = file.strip_prefix(&root).ok()?;
            let rel = rel.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
            (!rel.is_empty() && rel != "." && !rel.split('/').any(|segment| segment == ".."))
                .then_some((id, root, rel))
        })
        .max_by_key(|(_, root, _)| root.as_os_str().len());
    let Some((_, checkout, _)) = candidate else {
        s.notice = Some("File links open only inside an added project.".into());
        return;
    };
    // The preview takes a canonical regular file: resolve symlinks and require that
    // the real path is still inside the project, so a link cannot escape it.
    let root = std::fs::canonicalize(&checkout).unwrap_or(checkout);
    match std::fs::canonicalize(&file) {
        Ok(real) if real.is_file() && real.starts_with(&root) => {
            crate::file_preview::show(s, real, tx);
        }
        _ => s.notice = Some("File links open only inside an added project.".into()),
    }
}
