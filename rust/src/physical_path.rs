//! Symlink-aware physical path resolution.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

const MAX_SYMLINKS: usize = 64;

enum Piece {
    Parent,
    Normal(OsString),
}

fn split_path(input: &Path) -> (PathBuf, VecDeque<Piece>) {
    let mut root = PathBuf::new();
    let mut queue = VecDeque::new();
    for component in input.components() {
        match component {
            Component::Prefix(prefix) => root.push(prefix.as_os_str()),
            Component::RootDir => root.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => queue.push_back(Piece::Parent),
            Component::Normal(name) => queue.push_back(Piece::Normal(name.to_os_string())),
        }
    }
    (root, queue)
}

/// Resolve `input` physically, applying parent segments after symlinks.
///
/// Windows may collapse `..` lexically before following a symlink; walking
/// components here keeps POSIX realpath traversal semantics on every platform.
#[must_use]
pub(crate) fn resolve_physical_path(input: &Path) -> PathBuf {
    let raw = if input.is_absolute() {
        input.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(input))
            .unwrap_or_else(|_| input.to_path_buf())
    };
    let (mut root, mut queue) = split_path(&raw);
    let mut resolved: Vec<OsString> = Vec::new();
    let mut symlinks = 0;
    while let Some(piece) = queue.pop_front() {
        match piece {
            Piece::Parent => {
                resolved.pop();
            }
            Piece::Normal(name) => {
                resolved.push(name);
                let mut candidate = root.clone();
                for part in &resolved {
                    candidate.push(part);
                }
                let is_link = std::fs::symlink_metadata(&candidate)
                    .is_ok_and(|meta| meta.file_type().is_symlink());
                if !is_link {
                    continue;
                }
                symlinks += 1;
                if symlinks > MAX_SYMLINKS {
                    return raw;
                }
                let Ok(target) = std::fs::read_link(&candidate) else {
                    continue;
                };
                resolved.pop();
                if target.is_absolute() {
                    let (new_root, target_queue) = split_path(&target);
                    root = new_root;
                    resolved.clear();
                    for item in target_queue.into_iter().rev() {
                        queue.push_front(item);
                    }
                } else {
                    let (_, target_queue) = split_path(&target);
                    for item in target_queue.into_iter().rev() {
                        queue.push_front(item);
                    }
                }
            }
        }
    }
    let mut output = root;
    for part in resolved {
        output.push(part);
    }
    output
}
