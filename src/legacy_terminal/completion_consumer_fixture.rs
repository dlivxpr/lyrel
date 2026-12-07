use super::*;
use crate::legacy_terminal::completion::state::CompletionCwd;
use lyrel_core::daemon::protocol::{SftpEntry, SftpEntryKind};

pub fn remote_request(view: &mut TerminalView) -> RemoteRequest {
    let context = view.completion_context();
    match view.completion.tab(
        view.input.editor_mut(),
        context,
        CompletionCwd {
            local: None,
            share: None,
            remote: Some("/work"),
            remote_generators: false,
        },
        Some("bash"),
        true,
        true,
    ) {
        CompletionWork::Remote(request) => request,
        _ => panic!("the path needs a listing from the remote filesystem"),
    }
}

pub fn entries(names: &[&str], dirs: bool) -> Vec<SftpEntry> {
    names
        .iter()
        .map(|name| SftpEntry {
            name: name.to_string(),
            kind: if dirs {
                SftpEntryKind::Dir
            } else {
                SftpEntryKind::File
            },
            size: 0,
            mtime: 0,
            permissions: 0,
            target_is_dir: false,
        })
        .collect()
}

pub fn shown(view: &TerminalView) -> Vec<String> {
    view.completion
        .items()
        .iter()
        .map(|candidate| candidate.text.clone())
        .collect()
}

pub fn generator_request(view: &mut TerminalView, cwd: &std::path::Path) -> (u64, usize) {
    let context = view.completion_context();
    match view.completion.tab(
        view.input.editor_mut(),
        context,
        CompletionCwd {
            local: Some(cwd),
            share: None,
            remote: None,
            remote_generators: false,
        },
        Some("bash"),
        true,
        true,
    ) {
        CompletionWork::Generators {
            generation,
            scripts,
            ..
        } => (generation, scripts.len()),
        _ => panic!("git's signature must request its real branch generators"),
    }
}

pub fn parsed(words: &[&str]) -> Vec<crate::legacy_terminal::generator::Parsed> {
    words
        .iter()
        .map(|word| crate::legacy_terminal::generator::Parsed {
            text: word.to_string(),
            description: None,
        })
        .collect()
}
