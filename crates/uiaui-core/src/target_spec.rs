//! A description of an inspection target that outlives the target's process.
//!
//! A live `Target` names a process ID, its creation time, and possibly a
//! window handle, all of which change when the application restarts. A
//! `TargetSpec` records what identifies the application instead, so the
//! inspector can find the same application or window again after it reopens.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum Scope {
    #[default]
    Process,
    Window,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, rename_all = "camelCase"))]
pub struct TargetSpec {
    pub scope: Scope,
    /// Executable file name, such as `notepad.exe`. Empty when it could not be read.
    pub executable: String,
    /// Full executable path. Packaged apps change it when they update, so it only adds confidence.
    pub path: Option<String>,
    /// AppUserModelID of the window. Distinguishes packaged apps that share a host process.
    pub app_id: Option<String>,
    /// Window class name. Window targets only.
    pub class: Option<String>,
    /// Window title, or the process label for process targets.
    pub title: String,
}

/// How a spec resolved against the running targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match<T> {
    /// Nothing running matches.
    Missing,
    /// One target matches better than every other.
    Found(T),
    /// Several targets match equally well, best first.
    Ambiguous(Vec<T>),
}

impl TargetSpec {
    /// A short human-readable name for messages, such as `notepad.exe` or
    /// `"Untitled - Notepad" (notepad.exe)`.
    pub fn describe(&self) -> String {
        let executable = if self.executable.is_empty() {
            "the application"
        } else {
            &self.executable
        };
        match self.scope {
            Scope::Window if !self.title.is_empty() => format!("\"{}\" ({executable})", self.title),
            _ if self.executable.is_empty() && !self.title.is_empty() => self.title.clone(),
            _ => executable.to_owned(),
        }
    }

    /// Scores how well `candidate` identifies the same target, or `None` when
    /// it cannot be the same target. Higher is better.
    pub fn score(&self, candidate: &TargetSpec) -> Option<u32> {
        if candidate.scope != self.scope
            || !candidate.executable.eq_ignore_ascii_case(&self.executable)
        {
            return None;
        }
        if let (Some(a), Some(b)) = (&self.app_id, &candidate.app_id)
            && !a.eq_ignore_ascii_case(b)
        {
            return None;
        }
        if let (Some(a), Some(b)) = (&self.class, &candidate.class)
            && a != b
        {
            return None;
        }
        let same_app = matches!((&self.app_id, &candidate.app_id), (Some(_), Some(_)));
        let title = if !self.title.is_empty() && self.title == candidate.title {
            6
        } else if title_tail(&self.title).is_some()
            && title_tail(&self.title) == title_tail(&candidate.title)
        {
            3
        } else {
            0
        };
        // Without an executable name, only an identical title is evidence. A
        // window also needs evidence beyond its executable: several unrelated
        // packaged apps share ApplicationFrameHost.exe and its window class.
        if (self.executable.is_empty() && title != 6)
            || (self.scope == Scope::Window && !same_app && title == 0)
        {
            return None;
        }
        let path = match (&self.path, &candidate.path) {
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => 2,
            _ => 0,
        };
        let class = u32::from(self.class.is_some() && self.class == candidate.class);
        Some(1 + if same_app { 8 } else { 0 } + title + path + class)
    }

    /// Ranks `candidates` against this spec and decides whether one is a clear match.
    pub fn resolve<T>(&self, candidates: Vec<T>, spec: impl Fn(&T) -> &TargetSpec) -> Match<T> {
        let mut ranked: Vec<_> = candidates
            .into_iter()
            .filter_map(|candidate| Some((self.score(spec(&candidate))?, candidate)))
            .collect();
        ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        match ranked.as_slice() {
            [] => Match::Missing,
            [_] => Match::Found(ranked.pop().unwrap().1),
            [first, second, ..] if first.0 > second.0 => {
                Match::Found(ranked.into_iter().next().unwrap().1)
            }
            [first, ..] => {
                let best = first.0;
                Match::Ambiguous(
                    ranked
                        .into_iter()
                        .take_while(|(score, _)| *score == best)
                        .map(|(_, candidate)| candidate)
                        .collect(),
                )
            }
        }
    }
}

/// The application part of a conventional `Document - Application` title.
fn title_tail(title: &str) -> Option<&str> {
    let tail = [" - ", " \u{2014} ", " \u{2013} ", " | "]
        .iter()
        .filter_map(|separator| title.rfind(separator).map(|at| at + separator.len()))
        .max()
        .map_or(title, |start| &title[start..])
        .trim();
    (!tail.is_empty()).then_some(tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(executable: &str, path: &str) -> TargetSpec {
        TargetSpec {
            scope: Scope::Process,
            executable: executable.into(),
            path: Some(path.into()),
            title: executable.into(),
            ..TargetSpec::default()
        }
    }

    fn window(executable: &str, class: &str, title: &str) -> TargetSpec {
        TargetSpec {
            scope: Scope::Window,
            executable: executable.into(),
            path: Some(format!(r"C:\Windows\{executable}")),
            class: Some(class.into()),
            title: title.into(),
            ..TargetSpec::default()
        }
    }

    fn found(spec: &TargetSpec, candidates: &[TargetSpec]) -> Match<usize> {
        let owned = candidates.iter().cloned().enumerate().collect();
        match spec.resolve(owned, |(_, candidate)| candidate) {
            Match::Missing => Match::Missing,
            Match::Found((i, _)) => Match::Found(i),
            Match::Ambiguous(all) => Match::Ambiguous(all.into_iter().map(|(i, _)| i).collect()),
        }
    }

    #[test]
    fn a_restarted_process_matches_by_executable_even_after_its_path_changes() {
        let spec = process(
            "WindowsTerminal.exe",
            r"C:\Program Files\WindowsApps\Terminal_1.20\WindowsTerminal.exe",
        );
        let updated = process(
            "windowsterminal.exe",
            r"C:\Program Files\WindowsApps\Terminal_1.21\WindowsTerminal.exe",
        );
        let other = process("notepad.exe", r"C:\Windows\notepad.exe");
        assert_eq!(found(&spec, &[other, updated]), Match::Found(1));
    }

    #[test]
    fn a_reopened_window_matches_when_only_its_document_name_changed() {
        let spec = window("notepad.exe", "Notepad", "notes.txt - Notepad");
        let reopened = window("notepad.exe", "Notepad", "Untitled - Notepad");
        assert_eq!(found(&spec, &[reopened]), Match::Found(0));
    }

    #[test]
    fn an_identical_title_beats_a_matching_application_name() {
        let spec = window("notepad.exe", "Notepad", "notes.txt - Notepad");
        let candidates = [
            window("notepad.exe", "Notepad", "other.txt - Notepad"),
            window("notepad.exe", "Notepad", "notes.txt - Notepad"),
        ];
        assert_eq!(found(&spec, &candidates), Match::Found(1));
    }

    #[test]
    fn equally_good_candidates_are_ambiguous() {
        let spec = window("notepad.exe", "Notepad", "notes.txt - Notepad");
        let candidates = [
            window("notepad.exe", "Notepad", "a.txt - Notepad"),
            window("notepad.exe", "Notepad", "b.txt - Notepad"),
            window("notepad.exe", "Notepad", "c"),
        ];
        assert_eq!(found(&spec, &candidates), Match::Ambiguous(vec![0, 1]));
    }

    #[test]
    fn packaged_apps_sharing_a_host_are_told_apart_by_app_id() {
        let host = |app: &str, title: &str| TargetSpec {
            app_id: Some(app.into()),
            ..window("ApplicationFrameHost.exe", "ApplicationFrameWindow", title)
        };
        let spec = host(
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            "Calculator",
        );
        let settings = host(
            "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
            "Settings",
        );
        assert_eq!(
            found(&spec, std::slice::from_ref(&settings)),
            Match::Missing
        );
        let calculator = host(
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            "Calculator – Scientific",
        );
        assert_eq!(found(&spec, &[settings, calculator]), Match::Found(1));
    }

    #[test]
    fn windows_need_more_evidence_than_a_shared_executable() {
        let spec = window(
            "ApplicationFrameHost.exe",
            "ApplicationFrameWindow",
            "Calculator",
        );
        let other = window(
            "ApplicationFrameHost.exe",
            "ApplicationFrameWindow",
            "Settings",
        );
        assert_eq!(found(&spec, &[other]), Match::Missing);
    }

    #[test]
    fn scope_executable_and_class_must_agree() {
        let spec = window("notepad.exe", "Notepad", "Untitled - Notepad");
        assert_eq!(
            spec.score(&window("wordpad.exe", "Notepad", "Untitled - Notepad")),
            None
        );
        assert_eq!(
            spec.score(&window("notepad.exe", "#32770", "Untitled - Notepad")),
            None
        );
        assert_eq!(
            spec.score(&TargetSpec {
                scope: Scope::Process,
                ..spec.clone()
            }),
            None
        );
    }

    #[test]
    fn an_unreadable_executable_requires_an_identical_title() {
        let spec = TargetSpec {
            title: "Protected".into(),
            ..TargetSpec::default()
        };
        assert!(
            spec.score(&TargetSpec {
                title: "Protected".into(),
                ..TargetSpec::default()
            })
            .is_some()
        );
        assert_eq!(
            spec.score(&TargetSpec {
                title: "Other".into(),
                ..TargetSpec::default()
            }),
            None
        );
    }

    #[test]
    fn describes_targets_for_messages() {
        assert_eq!(process("notepad.exe", "").describe(), "notepad.exe");
        assert_eq!(
            window("notepad.exe", "Notepad", "a.txt - Notepad").describe(),
            "\"a.txt - Notepad\" (notepad.exe)"
        );
        assert_eq!(
            title_tail("a - b — Visual Studio Code"),
            Some("Visual Studio Code")
        );
        assert_eq!(title_tail("Calculator"), Some("Calculator"));
        assert_eq!(title_tail(""), None);
    }
}
