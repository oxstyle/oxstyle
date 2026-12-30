use std::path::{Component, Path, PathBuf};

use crate::format::Context;

fn effective_cwd<'context>(ctx: &Context<'context>) -> &'context Path {
    ctx.render.report_cwd.unwrap_or(ctx.render.process_cwd)
}

pub(super) fn absolute_context_cwd<'context>(ctx: &Context<'context>) -> PathBuf {
    let cwd = effective_cwd(ctx);
    if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        ctx.render.process_cwd.join(cwd)
    }
}

pub(super) fn resolve_against_base(path: &Path, base: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// A source path relative to the working directory, used by the CI formats.
pub(super) fn display_source<'context>(source: Option<&str>, ctx: &Context<'context>) -> String {
    let Some(source) = source.filter(|source| !source.is_empty()) else {
        return String::new();
    };
    if source.starts_with('<') {
        return source.to_owned();
    }
    let cwd = absolute_context_cwd(ctx);
    let path = resolve_against_base(Path::new(source), &cwd);
    let mut output = String::new();
    write_relative_path(&mut output, &cwd, &path, ctx.render.process_cwd);
    output
}

/// An absolute component stream equivalent to
/// `process_cwd.join(path)` followed by `Path::components`, without building
/// the joined `PathBuf`.
struct AbsoluteComponents<'path> {
    process_components: Option<std::path::Components<'path>>,
    prefix: Option<Component<'path>>,
    path_components: std::path::Components<'path>,
}

impl<'path> AbsoluteComponents<'path> {
    fn new(process_cwd: &'path Path, path: &'path Path) -> Self {
        let first_component = path.components().next();
        match first_component {
            Some(Component::Prefix(_)) => Self {
                process_components: None,
                prefix: None,
                path_components: path.components(),
            },
            Some(Component::RootDir) => {
                let prefix = process_cwd
                    .components()
                    .next()
                    .filter(|component| matches!(component, Component::Prefix(_)));
                Self {
                    process_components: None,
                    prefix,
                    path_components: path.components(),
                }
            }
            _ => Self {
                process_components: Some(process_cwd.components()),
                prefix: None,
                path_components: path.components(),
            },
        }
    }
}

impl<'path> Iterator for AbsoluteComponents<'path> {
    type Item = Component<'path>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(process_components) = &mut self.process_components
            && let Some(component) = process_components.next()
        {
            return Some(component);
        }
        if let Some(prefix) = self.prefix.take() {
            return Some(prefix);
        }
        self.path_components.next()
    }
}

#[cfg(test)]
fn relative_path(from: &Path, to: &Path, process_cwd: &Path) -> String {
    let mut output = String::new();
    write_relative_path(&mut output, from, to, process_cwd);
    output
}

pub(super) fn write_relative_path(output: &mut String, from: &Path, to: &Path, process_cwd: &Path) {
    let has_dot_components = |path: &Path| {
        AbsoluteComponents::new(process_cwd, path)
            .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    };
    if !has_dot_components(from) && !has_dot_components(to) {
        write_relative_components(
            output,
            AbsoluteComponents::new(process_cwd, from),
            AbsoluteComponents::new(process_cwd, to),
        );
        return;
    }
    let from_components = normalized_components(process_cwd, from);
    let to_components = normalized_components(process_cwd, to);
    write_relative_components(
        output,
        from_components.into_iter(),
        to_components.into_iter(),
    );
}

/// Resolves `.` and `..` lexically, as `path.resolve` does, into the final
/// component sequence.
fn normalized_components<'path>(
    process_cwd: &'path Path,
    path: &'path Path,
) -> Vec<Component<'path>> {
    let mut stack = Vec::new();
    for component in AbsoluteComponents::new(process_cwd, path) {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(stack.last(), Some(Component::Normal(_))) {
                    stack.pop();
                }
            }
            other => stack.push(other),
        }
    }
    stack
}

fn write_relative_components<'path>(
    output: &mut String,
    mut from_components: impl Iterator<Item = Component<'path>>,
    mut to_components: impl Iterator<Item = Component<'path>>,
) {
    let mut common_components = 0usize;
    let mut from_component_count = 0usize;
    let mut pending_to_component = None;
    loop {
        match (from_components.next(), to_components.next()) {
            (Some(from_component), Some(to_component)) => {
                from_component_count += 1;
                if from_component == to_component {
                    common_components += 1;
                } else {
                    pending_to_component = Some(to_component);
                    break;
                }
            }
            (Some(_), None) => {
                from_component_count += 1;
                break;
            }
            (None, Some(to_component)) => {
                pending_to_component = Some(to_component);
                break;
            }
            (None, None) => break,
        }
    }
    for _ in from_components {
        from_component_count += 1;
    }
    let mut wrote_component = false;
    for _ in common_components..from_component_count {
        if wrote_component {
            output.push('/');
        }
        output.push_str("..");
        wrote_component = true;
    }
    for component in pending_to_component.into_iter().chain(to_components) {
        if wrote_component {
            output.push('/');
        }
        output.push_str(&component.as_os_str().to_string_lossy());
        wrote_component = true;
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn relative_path_handles_root_parent_and_normalization_edges() {
        assert_eq!(
            relative_path(Path::new("/work/a"), Path::new("/work/a"), Path::new("/")),
            "",
        );
        assert_eq!(
            relative_path(Path::new("/work/a/b"), Path::new("/work/a"), Path::new("/")),
            "..",
        );
        assert_eq!(
            relative_path(Path::new("/"), Path::new("/work/a.css"), Path::new("/")),
            "work/a.css",
        );
        assert_eq!(
            relative_path(Path::new("/"), Path::new("/../a.css"), Path::new("/")),
            "a.css",
            "`..` above the root stays at the root",
        );
        assert_eq!(
            relative_path(
                Path::new("/work/a"),
                Path::new("/work/a/../c"),
                Path::new("/")
            ),
            "../c",
        );
        assert_eq!(
            relative_path(
                Path::new("/work/"),
                Path::new("/work/a.css"),
                Path::new("/")
            ),
            "a.css",
            "a trailing CELL_GAP is ignored",
        );
        assert_eq!(
            relative_path(Path::new(""), Path::new("a.css"), Path::new("/work")),
            "a.css",
            "an empty base resolves against the process cwd",
        );
        assert_eq!(
            relative_path(
                Path::new("/work"),
                Path::new("/work/a/b.css"),
                Path::new("/work"),
            ),
            "a/b.css",
            "the common prefix is stripped",
        );
        assert_eq!(
            relative_path(
                Path::new("/work/a"),
                Path::new("/work/b.css"),
                Path::new("/")
            ),
            "../b.css",
            "a sibling path climbs out of the common prefix",
        );
        assert_eq!(
            relative_path(Path::new("."), Path::new("a.css"), Path::new("/work")),
            "a.css",
            "both sides resolve against the process cwd",
        );
        assert_eq!(
            relative_path(
                Path::new("/work"),
                Path::new("/work/./a.css"),
                Path::new("/")
            ),
            "a.css",
            "`.` components are resolved away",
        );
    }

    #[cfg(unix)]
    #[test]
    fn relative_path_replaces_non_utf8_components() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let target = Path::new("/work").join(OsStr::from_bytes(b"\xFF.css"));
        assert_eq!(
            relative_path(Path::new("/work"), &target, Path::new("/")),
            "\u{FFFD}.css",
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_relative_path_differs_from_stylelint_for_other_drives() {
        assert_eq!(
            relative_path(
                Path::new("C:\\work"),
                Path::new("C:\\work\\a.css"),
                Path::new("C:\\work")
            ),
            "a.css",
        );
        assert_eq!(
            relative_path(
                Path::new("C:\\work"),
                Path::new("D:\\x\\a.css"),
                Path::new("C:\\work")
            ),
            "../../../D:/\\/x/a.css",
        );
        assert_eq!(
            relative_path(
                Path::new("C:\\work"),
                Path::new("C:\\Work\\a.css"),
                Path::new("C:\\work")
            ),
            "../Work/a.css",
            "Windows path.relative folds case; this port compares components literally",
        );
    }
}
