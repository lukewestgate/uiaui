use rustyline::{DefaultEditor, ExternalPrinter, error::ReadlineError};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;
use uiaui_core::{
    Backend, Config, Connection, Element, ElementId, Freshness, FreshnessFilter, LiveReply, Match,
    Picker, PickerEvent, PickerMode, Request, Results, Scope, SearchFilter, SearchOrder, Session,
    Status, Target, TargetSpec, Timing, TreeView, Visibility, WatchInfo, WatchOptions, WatchStream,
    WatchUpdate,
};

const PAGE_SIZE: usize = 20;
const TREE_INDENT: &str = "  ";
const USAGE: &str = "uiaui [--tree-view raw|control] [--reconcile-min SECONDS] [--reconcile-max SECONDS] [--no-reconnect]";
const HELP: &str = "\
targets, t                        List processes and their windows
attach, a <number>                Attach to a target from the latest list
attach last                       Attach to the last target again, even after either app restarted
pick window                       Click a window to attach (interactive only)
pick element                      Click an element to show its ID and path (interactive only)
detach, dt                        End the current session
search, s [text] [filters]        Search indexed Names and AutomationIds
more, m                           Show the next page of results
children, c [selector]            Show indexed roots or an element's children
dump, d [selector]                Print the indexed tree or an element's subtree
inspect, i <selector> [--details] Read live properties and supported patterns
highlight, h <selector> [--hold]  Highlight matches for two seconds or track them
unhighlight                      Clear the highlight
watch [selector] [--fields names] [--interval ms]  Highlight and watch an element, or list watches
unwatch <id|all>                  Stop one or all watches
refresh, r [selector]             Queue a refresh of the scope or a branch
pause                            Pause background discovery
resume                           Resume background discovery
events on|off                    Turn event-driven refresh on or off
reconnect on|off                 Reattach automatically when a closed target reopens
status, st                        Show tree view, discovery settings, and coverage
diagnostics, diag                 Show timings, events, and recent errors
Selectors accept an element ID or filters: --aid VALUE --name VALUE --type TYPE
Use --window ID with a root from children, or --freshness current|stale|unavailable.
Use --visibility on-screen|off-screen|unknown to filter indexed visibility.
Repeat --type or --window to match any listed value in that category.
Add --exact for full Name/AutomationId matches. Quote values containing spaces.
Search accepts --sort relevance|name|aid|type (default: relevance).
<command> > <file>                Write formatted output to a UTF-8 file
help, ?                           Show commands
quit, q, exit                     Exit the inspector";

type Res<T> = Result<T, String>;

#[derive(Debug, PartialEq, Eq)]
enum Command<'a> {
    Targets,
    Attach(usize),
    AttachLast,
    Pick(PickKind),
    Detach,
    Search(Cow<'a, str>, SearchFilter<'a>, SearchOrder),
    More,
    Children(Option<Selector<'a>>),
    Dump(Option<Selector<'a>>),
    Inspect(Selector<'a>, bool),
    Highlight(Selector<'a>, bool),
    Unhighlight,
    Watch(Option<(Selector<'a>, WatchOptions)>),
    Unwatch(Option<ElementId>),
    Refresh(Option<Selector<'a>>),
    Discovery(bool),
    Events(bool),
    Reconnect(bool),
    Status,
    Diagnostics,
    Help,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickKind {
    Window,
    Element,
}

impl PickKind {
    fn name(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Element => "element",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Selector<'a> {
    Id(ElementId),
    Filter(SearchFilter<'a>),
}

#[derive(Default)]
struct Arguments<'a> {
    positional: Vec<&'a str>,
    filter: SearchFilter<'a>,
    order: Option<SearchOrder>,
    special: bool,
    fields: Option<&'a str>,
    interval: Option<&'a str>,
    used_options: bool,
}

fn arguments<'a>(mut rest: &'a str, mode: ArgumentMode) -> Res<Arguments<'a>> {
    let mut args = Arguments::default();
    let mut options = true;
    while let Some((word, quoted)) = next_argument(&mut rest)? {
        if !options || quoted || !word.starts_with("--") {
            args.positional.push(word);
            continue;
        }
        args.used_options = true;
        let field = match word {
            "--" => {
                options = false;
                continue;
            }
            "--exact" if !args.filter.exact => {
                args.filter.exact = true;
                continue;
            }
            "--aid" => &mut args.filter.aid,
            "--name" => &mut args.filter.name,
            "--type" => {
                args.filter.types.push(option_value(&mut rest, word)?);
                continue;
            }
            "--window" => {
                args.filter
                    .windows
                    .push(element_id(option_value(&mut rest, word)?)?);
                continue;
            }
            "--freshness" if args.filter.freshness.is_none() => {
                let value = option_value(&mut rest, word)?;
                args.filter.freshness = Some(match value.to_ascii_lowercase().as_str() {
                    "current" => FreshnessFilter::Current,
                    "stale" => FreshnessFilter::Stale,
                    "unavailable" => FreshnessFilter::Unavailable,
                    _ => {
                        return Err(
                            "Expected current, stale, or unavailable after --freshness.".into()
                        );
                    }
                });
                continue;
            }
            "--visibility" if args.filter.visibility.is_none() => {
                let value = option_value(&mut rest, word)?;
                args.filter.visibility = Some(match value.to_ascii_lowercase().as_str() {
                    "on-screen" => Visibility::OnScreen,
                    "off-screen" => Visibility::OffScreen,
                    "unknown" => Visibility::Unknown,
                    _ => {
                        return Err(
                            "Expected on-screen, off-screen, or unknown after --visibility.".into(),
                        );
                    }
                });
                continue;
            }
            "--sort" if mode == ArgumentMode::Search => {
                if args.order.is_some() {
                    return Err("Duplicate option --sort.".into());
                }
                let value = option_value(&mut rest, word)?;
                args.order = Some(match value.to_ascii_lowercase().as_str() {
                    "relevance" => SearchOrder::Relevance,
                    "name" => SearchOrder::Name,
                    "aid" => SearchOrder::AutomationId,
                    "type" => SearchOrder::ControlType,
                    _ => return Err("Expected relevance, name, aid, or type after --sort.".into()),
                });
                continue;
            }
            "--fields" if mode == ArgumentMode::Watch => &mut args.fields,
            "--interval" if mode == ArgumentMode::Watch => &mut args.interval,
            "--exact" => return Err("Duplicate option --exact.".into()),
            "--freshness" => return Err("Duplicate option --freshness.".into()),
            "--visibility" => return Err("Duplicate option --visibility.".into()),
            option
                if (option == "--hold" && mode == ArgumentMode::Highlight)
                    || (option == "--details" && mode == ArgumentMode::Inspect) =>
            {
                if args.special {
                    return Err(format!("Duplicate option {option}."));
                }
                args.special = true;
                continue;
            }
            _ => return Err(format!("Unknown option {word}.")),
        };
        if field.is_some() {
            return Err(format!("Duplicate option {word}."));
        }
        *field = Some(option_value(&mut rest, word)?);
    }
    Ok(args)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArgumentMode {
    Default,
    Search,
    Highlight,
    Inspect,
    Watch,
}

fn next_argument<'a>(rest: &mut &'a str) -> Res<Option<(&'a str, bool)>> {
    let input = rest.trim_start();
    if input.is_empty() {
        return Ok(None);
    }
    if let Some(quoted) = input.strip_prefix('"') {
        let (word, next) = quoted.split_once('"').ok_or("Close the quoted argument.")?;
        if !next.is_empty() && !next.starts_with(char::is_whitespace) {
            return Err("Put a space after a quoted argument.".into());
        }
        *rest = next;
        Ok(Some((word, true)))
    } else {
        let end = input.find(char::is_whitespace).unwrap_or(input.len());
        *rest = &input[end..];
        Ok(Some((&input[..end], false)))
    }
}

fn option_value<'a>(rest: &mut &'a str, option: &str) -> Res<&'a str> {
    next_argument(rest)?
        .filter(|(value, quoted)| !value.trim().is_empty() && (*quoted || !value.starts_with("--")))
        .map(|(value, _)| value)
        .ok_or_else(|| format!("Expected a value after {option}."))
}

impl Arguments<'_> {
    fn has_filters(&self) -> bool {
        self.filter.aid.is_some()
            || self.filter.name.is_some()
            || !self.filter.types.is_empty()
            || !self.filter.windows.is_empty()
            || self.filter.freshness.is_some()
            || self.filter.visibility.is_some()
    }
}

fn selector<'a>(args: &Arguments<'a>) -> Res<Option<Selector<'a>>> {
    match args.positional.as_slice() {
        [] if args.has_filters() => Ok(Some(Selector::Filter(args.filter.clone()))),
        [] if !args.filter.exact => Ok(None),
        [id] if !args.has_filters() && !args.filter.exact => {
            element_id(id).map(Selector::Id).map(Some)
        }
        [] => Err("Use --exact with a filter.".into()),
        _ => Err("Use one numeric element ID or one or more filters.".into()),
    }
}

fn parse(line: &str) -> Res<Option<Command<'_>>> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let bad_args = || format!("Invalid arguments for {verb}.");
    let lower = verb.to_ascii_lowercase();
    let canonical = match lower.as_str() {
        "t" => "targets",
        "a" => "attach",
        "dt" => "detach",
        "s" => "search",
        "m" => "more",
        "c" => "children",
        "d" => "dump",
        "i" => "inspect",
        "h" => "highlight",
        "r" => "refresh",
        "st" => "status",
        "diag" => "diagnostics",
        "?" => "help",
        "q" | "exit" => "quit",
        _ => &lower,
    };
    let command = match canonical {
        "targets" if rest.is_empty() => Command::Targets,
        "attach" if rest.eq_ignore_ascii_case("last") => Command::AttachLast,
        "attach" => Command::Attach(
            rest.parse::<usize>()
                .ok()
                .filter(|i| *i > 0)
                .ok_or_else(bad_args)?,
        ),
        "pick" if rest.eq_ignore_ascii_case("window") => Command::Pick(PickKind::Window),
        "pick" if rest.eq_ignore_ascii_case("element") => Command::Pick(PickKind::Element),
        "detach" if rest.is_empty() => Command::Detach,
        "search" => {
            let args = arguments(rest, ArgumentMode::Search)?;
            let query = if args.used_options {
                Cow::Owned(args.positional.join(" "))
            } else if let [one] = args.positional.as_slice() {
                Cow::Borrowed(*one)
            } else {
                Cow::Borrowed(rest)
            };
            if args.filter.exact && query.trim().is_empty() && !args.has_filters() {
                return Err("Use --exact with search text or a filter.".into());
            }
            Command::Search(query, args.filter, args.order.unwrap_or_default())
        }
        "more" if rest.is_empty() => Command::More,
        "children" => Command::Children(selector(&arguments(rest, ArgumentMode::Default)?)?),
        "dump" => Command::Dump(selector(&arguments(rest, ArgumentMode::Default)?)?),
        "inspect" => {
            let args = arguments(rest, ArgumentMode::Inspect)?;
            Command::Inspect(
                selector(&args)?.ok_or("Inspect requires an element ID or filter.")?,
                args.special,
            )
        }
        "highlight" => {
            let args = arguments(rest, ArgumentMode::Highlight)?;
            Command::Highlight(
                selector(&args)?.ok_or("Highlight requires an element ID or filter.")?,
                args.special,
            )
        }
        "unhighlight" if rest.is_empty() => Command::Unhighlight,
        "watch" if rest.is_empty() => Command::Watch(None),
        "watch" => {
            let args = arguments(rest, ArgumentMode::Watch)?;
            let element = selector(&args)?.ok_or("Watch requires an element ID or filter.")?;
            let fields = args.fields.map_or_else(Vec::new, |fields| {
                fields.split(',').map(str::to_owned).collect()
            });
            let interval = args
                .interval
                .map(|value| {
                    value
                        .parse::<u64>()
                        .map(Duration::from_millis)
                        .map_err(|_| "Expected a watch interval in milliseconds.")
                })
                .transpose()?;
            Command::Watch(Some((element, WatchOptions::new(fields, interval)?)))
        }
        "unwatch" if rest.eq_ignore_ascii_case("all") => Command::Unwatch(None),
        "unwatch" => Command::Unwatch(Some(element_id(rest)?)),
        "refresh" => Command::Refresh(selector(&arguments(rest, ArgumentMode::Default)?)?),
        "pause" if rest.is_empty() => Command::Discovery(false),
        "resume" if rest.is_empty() => Command::Discovery(true),
        "events" if rest.eq_ignore_ascii_case("on") => Command::Events(true),
        "events" if rest.eq_ignore_ascii_case("off") => Command::Events(false),
        "events" => return Err("Use events on or events off.".into()),
        "reconnect" if rest.eq_ignore_ascii_case("on") => Command::Reconnect(true),
        "reconnect" if rest.eq_ignore_ascii_case("off") => Command::Reconnect(false),
        "reconnect" => return Err("Use reconnect on or reconnect off.".into()),
        "status" if rest.is_empty() => Command::Status,
        "diagnostics" if rest.is_empty() => Command::Diagnostics,
        "help" if rest.is_empty() => Command::Help,
        "quit" if rest.is_empty() => Command::Quit,
        _ => return Err("Unknown command or extra arguments.".into()),
    };
    Ok(Some(command))
}

fn element_id(value: &str) -> Res<ElementId> {
    value
        .parse::<ElementId>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| "Expected a positive element ID.".into())
}

fn split_redirection(line: &str) -> Res<(&str, Option<&Path>)> {
    let mut quoted = false;
    for (index, ch) in line.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            '>' if !quoted => {
                let command = line[..index].trim();
                if command.is_empty() {
                    return Err("Expected a command before >.".into());
                }
                let destination = line[index + 1..].trim();
                let path = if let Some(quoted_path) = destination.strip_prefix('"') {
                    quoted_path
                        .strip_suffix('"')
                        .ok_or("Close the quotes around the output path.")?
                } else {
                    if destination.contains(char::is_whitespace) {
                        return Err("Quote output paths that contain spaces.".into());
                    }
                    destination
                };
                if path.is_empty() || path.contains(['"', '<', '>']) {
                    return Err("Use > followed by one output file path.".into());
                }
                return Ok((command, Some(Path::new(path))));
            }
            _ => {}
        }
    }
    Ok((line, None))
}

fn save_output(path: &Path, text: &str) -> Res<()> {
    std::fs::write(path, format!("{text}\n"))
        .map_err(|error| format!("Could not write {:?}: {error}", path.display()))
}

struct Page {
    rows: Results,
    offset: usize,
    view: View,
}

enum View {
    Search,
    Children(Option<Arc<Element>>),
}

struct Shell {
    backend: Backend,
    picker: Option<Picker>,
    targets: Vec<Target>,
    page: Option<Page>,
    current: Arc<AtomicU64>,
    /// The session whose closing and reopening the reporter announces.
    monitored: Arc<Mutex<Option<Session>>>,
}

enum Outcome {
    Text(String),
    Live(Request),
    Watch(Request, WatchStream),
    Quit,
}

impl Shell {
    fn session(&self) -> Res<&Session> {
        self.backend
            .session()
            .ok_or_else(|| "Choose a target first. Type targets to list them.".into())
    }

    fn select(
        &mut self,
        selector: Option<Selector<'_>>,
        multiple: bool,
    ) -> Res<Option<Vec<ElementId>>> {
        match selector {
            None => Ok(Some(Vec::new())),
            Some(Selector::Id(id)) => Ok(Some(vec![id])),
            Some(Selector::Filter(filter)) => {
                let rows = self.session()?.search_with("", filter);
                if can_select(rows.total, multiple) {
                    return Ok(Some(rows.rows.iter().map(|(row, _)| row.id).collect()));
                }
                self.page = Some(Page {
                    rows,
                    offset: 0,
                    view: View::Search,
                });
                Ok(None)
            }
        }
    }

    fn selection_text(&mut self) -> Outcome {
        let multiple = self.page.as_ref().is_some_and(|page| page.rows.total > 1);
        let results = self.page_text();
        Outcome::Text(if multiple {
            format!(
                "Several elements match. Choose a numeric element ID or narrow the filters.\n\n{results}"
            )
        } else {
            results
        })
    }

    fn finish_attach(&mut self, session: &Session) -> String {
        self.current.store(session.id(), Ordering::Release);
        *self.monitored.lock().unwrap() = Some(session.clone());
        remember(session.target().spec());
        self.page = None;
        let discovery = if self.backend.config().background {
            "Indexing runs in the background."
        } else {
            "Background discovery is paused. Use refresh or resume to start indexing."
        };
        format!(
            "Attaching to {} (PID {}). {discovery}",
            safe(&session.target().label),
            session.target().pid
        )
    }

    fn pick(&mut self, kind: PickKind, interactive: bool) -> Res<String> {
        if !interactive {
            return Err(format!(
                "pick {} requires an interactive terminal.",
                kind.name()
            ));
        }
        let (mode, instructions) = match kind {
            PickKind::Window => (
                PickerMode::Windows,
                "Hover over a window and click to attach.",
            ),
            PickKind::Element => {
                let session = self.session()?;
                if !session.status().connection.is_live() {
                    return Err("The target is no longer available.".into());
                }
                (
                    PickerMode::Elements {
                        session: session.id(),
                        target: session.target().clone(),
                        once: true,
                    },
                    "Hover over an element in the attached target and click to select it.",
                )
            }
        };
        // Keep the hook alive after each pick so it can swallow the captured
        // click or Escape key release even after returning to the prompt.
        if self.picker.is_none() {
            self.picker = Some(Picker::start(None)?);
        }
        let picker = self.picker.as_mut().unwrap();
        println!("{instructions} Press Escape to cancel.");
        picker.set_mode(&self.backend, mode);
        let event = loop {
            if let Some(event) = picker.poll(&mut self.backend) {
                break event;
            }
            thread::sleep(Picker::POLL_INTERVAL);
        };
        match event {
            PickerEvent::Window(result) => result.map(|session| self.finish_attach(&session)),
            PickerEvent::Element { session, result } => {
                let id = result?;
                let active = self.session()?;
                if active.id() != session {
                    return Err("The target session changed.".into());
                }
                let path = active
                    .element_path(id)
                    .ok_or("The picked element is no longer indexed.")?;
                Ok(picked_element_text(id, &path))
            }
            PickerEvent::Cancelled => Ok(match kind {
                PickKind::Window => "Window pick cancelled.",
                PickKind::Element => "Element pick cancelled.",
            }
            .into()),
        }
    }

    /// Switches to the session that replaced the current one after its
    /// target reopened. The reporter announces the change.
    fn adopt_reattached(&mut self) {
        if let Some(session) = self.backend.poll_reattach() {
            self.current.store(session.id(), Ordering::Release);
            remember(session.target().spec());
            self.page = None;
        }
    }

    fn attach_last(&mut self) -> Res<String> {
        let spec = recall()?;
        let target = match self.backend.resolve(&spec)? {
            Match::Found(target) => target,
            Match::Missing => return Err(format!("{} is not running.", safe(&spec.describe()))),
            Match::Ambiguous(_) => {
                return Err(format!(
                    "Several running targets match {}. Use targets and attach <number>.",
                    safe(&spec.describe())
                ));
            }
        };
        self.backend.validate_target(&target)?;
        self.current.store(0, Ordering::Release);
        let session = self.backend.attach(target)?;
        Ok(self.finish_attach(&session))
    }

    fn command(&mut self, command: Command<'_>, interactive: bool) -> Res<Outcome> {
        self.adopt_reattached();
        let text = match command {
            Command::Targets => {
                self.targets = self.backend.targets()?;
                let mut output = String::new();
                for (i, target) in self.targets.iter().enumerate() {
                    let scope = if target.scope == Scope::Window {
                        "window "
                    } else {
                        "process"
                    };
                    let _ = writeln!(
                        output,
                        "{:>3}  {scope}  PID {:<7}  {}",
                        i + 1,
                        target.pid,
                        safe(&target.label)
                    );
                }
                if output.is_empty() {
                    "No selectable windows found.".into()
                } else {
                    output.trim_end().into()
                }
            }
            Command::Attach(number) => {
                let target = self
                    .targets
                    .get(number - 1)
                    .cloned()
                    .ok_or("Choose a number from the latest targets list.")?;
                self.current.store(0, Ordering::Release);
                let session = self.backend.attach(target)?;
                self.finish_attach(&session)
            }
            Command::AttachLast => self.attach_last()?,
            Command::Pick(kind) => self.pick(kind, interactive)?,
            Command::Detach => {
                self.current.store(0, Ordering::Release);
                *self.monitored.lock().unwrap() = None;
                self.backend.detach()?;
                self.page = None;
                "Detached.".into()
            }
            Command::Search(query, filter, order) => {
                let session = self.session()?;
                let mut rows = session.search_with(&query, filter);
                rows.sort(order);
                self.page = Some(Page {
                    rows,
                    offset: 0,
                    view: View::Search,
                });
                self.page_text()
            }
            Command::Children(selector) => {
                let Some(ids) = self.select(selector, false)? else {
                    return Ok(self.selection_text());
                };
                let parent = ids.first().copied();
                let session = self.session()?;
                let branch = parent
                    .map(|id| session.element(id).ok_or("Unknown element ID."))
                    .transpose()?;
                let rows = session.children(parent);
                self.page = Some(Page {
                    rows,
                    offset: 0,
                    view: View::Children(branch),
                });
                self.page_text()
            }
            Command::Dump(selector) => {
                let Some(ids) = self.select(selector, false)? else {
                    return Ok(self.selection_text());
                };
                let root = ids.first().copied();
                let session = self.session()?;
                let snapshot = session.snapshot();
                let (tree, count) = render_tree(&snapshot, root)?;
                let noun = if count == 1 { "element" } else { "elements" };
                let mut output = format!("Indexed UIA tree\n\n{tree}{count} indexed {noun}.");
                append_coverage(&mut output, session.status());
                output
            }
            Command::More => {
                if !self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.offset < page.rows.total)
                {
                    return Err("No further results. Run search or children again.".into());
                }
                self.page_text()
            }
            Command::Status => status_text(&self.backend),
            Command::Diagnostics => diagnostics_text(&self.backend, self.session()?),
            Command::Inspect(selector, details) => {
                let Some(ids) = self.select(Some(selector), false)? else {
                    return Ok(self.selection_text());
                };
                return self.backend.inspect(ids[0], details).map(Outcome::Live);
            }
            Command::Highlight(selector, hold) => {
                let Some(ids) = self.select(Some(selector), true)? else {
                    return Ok(self.selection_text());
                };
                let request = if hold {
                    self.backend.hold_highlight(ids)
                } else {
                    self.backend.highlight_many(ids)
                };
                return request.map(Outcome::Live);
            }
            Command::Unhighlight => {
                self.backend.clear_highlight();
                "Highlight cleared.".into()
            }
            Command::Watch(None) => return self.backend.watches().map(Outcome::Live),
            Command::Watch(Some((selector, options))) => {
                let Some(ids) = self.select(Some(selector), false)? else {
                    return Ok(self.selection_text());
                };
                return self
                    .backend
                    .watch_highlighted(ids[0], options)
                    .map(|(request, stream)| Outcome::Watch(request, stream));
            }
            Command::Unwatch(id) => return self.backend.unwatch(id).map(Outcome::Live),
            Command::Refresh(selector) => {
                let Some(ids) = self.select(selector, false)? else {
                    return Ok(self.selection_text());
                };
                return self
                    .backend
                    .refresh(ids.first().copied())
                    .map(Outcome::Live);
            }
            Command::Discovery(background) => {
                self.backend.configure(Config {
                    background,
                    ..self.backend.config()
                })?;
                if background {
                    "Background discovery resumed.".into()
                } else {
                    "Background discovery paused.".into()
                }
            }
            Command::Events(events) => {
                self.backend.configure(Config {
                    events,
                    ..self.backend.config()
                })?;
                if events {
                    "Event-driven refresh enabled.".into()
                } else {
                    "Event-driven refresh disabled.".into()
                }
            }
            Command::Reconnect(reconnect) => {
                self.backend.configure(Config {
                    reconnect,
                    ..self.backend.config()
                })?;
                if reconnect {
                    "The inspector reattaches when a closed target reopens.".into()
                } else {
                    "Automatic reattachment disabled.".into()
                }
            }
            Command::Help => HELP.into(),
            Command::Quit => return Ok(Outcome::Quit),
        };
        Ok(Outcome::Text(text))
    }

    fn page_text(&mut self) -> String {
        let session = self.backend.session().unwrap();
        let status = session.status();
        let page = self.page.as_mut().unwrap();
        let end = (page.offset + PAGE_SIZE).min(page.rows.total);
        let mut output = match &page.view {
            View::Search => "Search results\n\n".into(),
            View::Children(Some(parent)) => {
                let mut heading = String::new();
                write_element(&mut heading, parent, page_state(session, parent));
                heading.push('\n');
                heading
            }
            View::Children(None) => "Indexed roots\n\n".into(),
        };
        for (row, _) in &page.rows.rows[page.offset..end] {
            if matches!(page.view, View::Children(Some(_))) {
                output.push_str(TREE_INDENT);
            }
            write_element(&mut output, row, page_state(session, row));
            output.push('\n');
            if matches!(page.view, View::Search)
                && let Some(parent) = row.parent
            {
                let _ = write!(output, "{TREE_INDENT}in [#{parent}]");
                if let Some(name) = session
                    .element(parent)
                    .and_then(|parent| parent.name.clone())
                    && !name.is_empty()
                {
                    let _ = write!(output, " {:?}", safe(&name));
                }
                if parent != row.window {
                    let _ = write!(output, " · win [#{}]", row.window);
                }
                output.push('\n');
            }
        }
        output.push('\n');
        if end == 0 {
            let _ = write!(output, "No indexed results.");
        } else {
            let _ = write!(
                output,
                "Showing {}–{} of {} indexed results.",
                page.offset + 1,
                end,
                page.rows.total
            );
        }
        page.offset = end;
        if end < page.rows.total {
            output.push_str(" Type more for the next page.");
        }
        append_coverage(&mut output, status);
        output
    }
}

fn can_select(count: usize, multiple: bool) -> bool {
    count == 1 || (multiple && count > 1)
}

fn append_coverage(output: &mut String, status: Status) {
    if status.partial || status.pending > 0 {
        output.push_str(
            "\nThe index is incomplete or refreshing. Run the command again for updates.",
        );
    }
    if let Some(error) = status.error {
        let _ = write!(output, "\n{}", safe(&error));
    }
}

fn page_state(session: &Session, row: &Element) -> Option<&'static str> {
    match session.entry(row.id) {
        None => Some("unavailable"),
        Some((current, state))
            if state == Freshness::Stale
                || current.name != row.name
                || current.automation_id != row.automation_id
                || current.control_type != row.control_type =>
        {
            Some("stale")
        }
        Some(_) => None,
    }
}

fn write_element(output: &mut String, row: &Element, state: Option<&str>) {
    let kind = row
        .control_type
        .as_deref()
        .filter(|kind| !kind.is_empty())
        .unwrap_or("Element");
    let _ = write!(output, "[#{}] {}", row.id, safe(kind));
    if let Some(name) = row.name.as_deref().filter(|name| !name.is_empty()) {
        let _ = write!(output, " {:?}", safe(name));
    }
    if let Some(id) = row.automation_id.as_deref().filter(|id| !id.is_empty()) {
        let id = safe(id);
        if id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
        {
            let _ = write!(output, "  aid={id}");
        } else {
            let _ = write!(output, "  aid={id:?}");
        }
    }
    if let Some(state) = state {
        let _ = write!(output, "  [{state}]");
    }
}

fn picked_element_text(id: ElementId, path: &[Arc<Element>]) -> String {
    let mut output = format!("Picked element [#{id}]\nAncestor path (root to element)");
    for row in path {
        output.push_str("\n  ");
        write_element(&mut output, row, None);
    }
    output
}

fn render_tree(
    snapshot: &[(Arc<Element>, Freshness)],
    root: Option<ElementId>,
) -> Res<(String, usize)> {
    let by_id: HashMap<_, _> = snapshot.iter().map(|entry| (entry.0.id, entry)).collect();
    let mut children = HashMap::<_, Vec<_>>::new();
    for entry in snapshot {
        let parent = entry.0.parent.filter(|id| by_id.contains_key(id));
        children.entry(parent).or_default().push(entry);
    }
    let roots = match root {
        Some(id) => vec![*by_id.get(&id).ok_or("Unknown element ID.")?],
        None => children.remove(&None).unwrap_or_default(),
    };
    let mut stack: Vec<_> = roots.into_iter().rev().map(|entry| (entry, 0)).collect();
    let mut output = String::new();
    let mut count = 0;
    while let Some(((row, freshness), depth)) = stack.pop() {
        for _ in 0..depth {
            output.push_str(TREE_INDENT);
        }
        write_element(
            &mut output,
            row,
            (*freshness == Freshness::Stale).then_some("stale"),
        );
        output.push('\n');
        count += 1;
        if let Some(branch) = children.remove(&Some(row.id)) {
            stack.extend(branch.into_iter().rev().map(|entry| (entry, depth + 1)));
        }
    }
    if count > 0 {
        output.push('\n');
    }
    Ok((output, count))
}

fn safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn property(value: Option<&str>) -> String {
    match value {
        None => "Unavailable".into(),
        Some("") => "\"\"".into(),
        Some(value) => safe(value),
    }
}

fn status_text(backend: &Backend) -> String {
    let view = match backend.tree_view() {
        TreeView::Raw => "Raw",
        TreeView::Control => "Control",
    };
    let config = backend.config();
    let background = if config.background {
        "Running"
    } else {
        "Paused"
    };
    let events = if config.events { "On" } else { "Off" };
    let reconnect = if config.reconnect { "On" } else { "Off" };
    let settings = format!(
        "Tree view · {view}\nBackground discovery · {background}\nEvent-driven refresh · {events}\nReattach on reopen · {reconnect}"
    );
    let Some(session) = backend.session() else {
        return format!("No target attached.\n{settings}");
    };
    let status = session.status();
    let state = match status.connection {
        Connection::Indexing => "Indexing (partial coverage)",
        Connection::Refreshing => "Refreshing changed areas",
        Connection::Current => "Current",
        Connection::Waiting => "Waiting for the target to reopen (cached results are stale)",
        Connection::Unavailable => "Target unavailable (cached results are stale)",
        Connection::Detached => "Detached",
    };
    let mut output = format!(
        "{} (PID {}) · {state} · {} indexed · {} pending\n{settings}",
        safe(&session.target().label),
        session.target().pid,
        status.indexed,
        status.pending
    );
    if status.event_warning && config.events {
        output.push_str("\nSome UIA event subscriptions failed.");
        if config.background {
            output.push_str(" Reconciliation is active.");
        }
    }
    if let Some(error) = status.error {
        let _ = write!(output, "\n{}", safe(&error));
    }
    output
}

fn diagnostics_text(backend: &Backend, session: &Session) -> String {
    let data = session.diagnostics();
    let mut output = status_text(backend);
    for (label, time) in [
        ("First indexed result", data.first_result),
        ("Initial coverage", data.initial_coverage),
    ] {
        if let Some(time) = time {
            let _ = write!(output, "\n{label} · {:.2?}", time);
        }
    }
    if let Some(age) = data.last_update.and_then(|time| time.elapsed().ok()) {
        let _ = write!(output, "\nLast successful scan · {:.2?} ago", age);
    }
    for (name, timing) in [
        ("Local search", data.search),
        ("Scan step", data.scan_step),
        ("Discovery scans", data.discovery),
        ("Refresh scans", data.refresh),
        ("Reconciliation scans", data.reconciliation),
        ("Live requests", data.live),
    ] {
        let Timing {
            count,
            last,
            max,
            total,
        } = timing;
        let _ = write!(
            output,
            "\n{name} · {count} completed · last {last:.2?} · max {max:.2?} · total {total:.2?}"
        );
    }
    let _ = write!(
        output,
        "\n{} elements processed · {} event hints",
        data.elements_processed, data.events
    );
    for error in data.recent_errors {
        let _ = write!(output, "\n  {}", safe(&error));
    }
    output
}

fn live_text(id: u64, response: LiveReply) -> String {
    match response {
        LiveReply::Inspection(inspection) => {
            let element = inspection.element;
            let mut output = format!("#{id} Live inspection · element [#{}]\n", element.id);
            for (label, value) in [
                ("Name", element.name),
                ("AutomationId", element.automation_id),
                ("Control type", element.control_type),
            ] {
                let _ = write!(output, "\n  {label:<22} {}", property(value.as_deref()));
            }
            if !inspection.properties.is_empty() {
                let _ = write!(output, "\n\nUIA properties");
                let width = inspection
                    .properties
                    .iter()
                    .map(|(label, _)| label.chars().count())
                    .max()
                    .unwrap_or(22)
                    .min(56);
                for (label, value) in inspection.properties {
                    let _ = write!(
                        output,
                        "\n  {:<width$}  {}",
                        safe(&label),
                        property(Some(&value))
                    );
                }
            }
            if !inspection.patterns.is_empty() {
                let _ = write!(
                    output,
                    "\n\nSupported patterns\n  {}",
                    inspection.patterns.join(", ")
                );
            }
            output
        }
        LiveReply::RefreshQueued => format!("#{id} Refresh queued."),
        LiveReply::Highlighted(highlights) => {
            let seconds = highlights.visible_for.as_secs();
            if !highlights.held && highlights.shown.len() == 1 && highlights.skipped.is_empty() {
                return format!("#{id} Highlighted for {seconds} seconds.");
            }
            let mut output = if highlights.held {
                format!(
                    "#{id} Holding highlight. {} visible of {} pinned.",
                    highlights.shown.len(),
                    highlights.shown.len() + highlights.skipped.len()
                )
            } else {
                format!(
                    "#{id} Highlighted {} elements for {seconds} seconds.",
                    highlights.shown.len()
                )
            };
            if !highlights.skipped.is_empty() {
                let _ = write!(output, "\nSkipped {}", highlights.skipped.len());
            }
            for (element, error) in highlights.skipped {
                let _ = write!(output, "\n  [#{element}] {}", safe(&error));
            }
            output
        }
        LiveReply::Watching(info) => format!("#{id} Watching {}", watch_summary(&info)),
        LiveReply::Watches(watches) if watches.is_empty() => format!("#{id} No active watches."),
        LiveReply::Watches(watches) => {
            let mut output = format!("#{id} Active watches");
            for watch in watches {
                let _ = write!(output, "\n  {}", watch_summary(&watch));
            }
            output
        }
        LiveReply::Unwatched(count) => format!(
            "#{id} Stopped {count} {}.",
            if count == 1 { "watch" } else { "watches" }
        ),
    }
}

fn watch_summary(watch: &WatchInfo) -> String {
    let fields = if watch.options.fields.is_empty() {
        "all properties".into()
    } else {
        safe(&watch.options.fields.join(", "))
    };
    let state = if watch.available {
        "available"
    } else {
        "unavailable"
    };
    format!(
        "[#{}] · {fields} · {} ms · {state}",
        watch.element,
        watch.options.interval.as_millis()
    )
}

fn watch_text(update: WatchUpdate) -> String {
    let mut output = format!("Watch [#{}]", update.element);
    for change in update.changes {
        let _ = write!(
            output,
            "\n  {}  {} → {}",
            safe(&change.field),
            property(change.previous.as_deref()),
            property(change.current.as_deref())
        );
    }
    output
}

fn live_output(id: u64, response: Res<LiveReply>, path: Option<&Path>) -> Res<Option<String>> {
    let reply = response.map_err(|error| format!("#{id} {}", safe(&error)))?;
    let text = live_text(id, reply);
    if let Some(path) = path {
        save_output(path, &text).map_err(|error| format!("#{id} {error}"))?;
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

struct PendingReply {
    request: Request,
    path: Option<PathBuf>,
    watch: Option<WatchStream>,
}

struct ActiveWatch {
    session: u64,
    stream: WatchStream,
    log: Option<PathBuf>,
}

/// Announces when the monitored target closes and when the inspector
/// reattaches to it after it reopens.
#[derive(Default)]
struct TargetMonitor {
    turns: u32,
    notice: Option<String>,
}

impl TargetMonitor {
    fn check(&mut self, monitored: &Mutex<Option<Session>>) -> Option<String> {
        self.turns = self.turns.wrapping_add(1);
        if !self.turns.is_multiple_of(8) {
            return None;
        }
        let mut monitored = monitored.lock().unwrap();
        let session = monitored.as_ref()?;
        if let Some(mut next) = session.successor() {
            while let Some(later) = next.successor() {
                next = later;
            }
            let text = format!(
                "{} reopened. Attached to {} (PID {}). Element IDs from the previous session no longer apply.",
                safe(&session.target().spec().describe()),
                safe(&next.target().label),
                next.target().pid
            );
            *monitored = Some(next);
            self.notice = None;
            return Some(text);
        }
        let status = session.status();
        let notice = (status.connection == Connection::Waiting)
            .then_some(status.error)
            .flatten();
        if notice == self.notice {
            return None;
        }
        self.notice.clone_from(&notice);
        notice.map(|text| safe(&text))
    }
}

fn reporter(
    mut print: impl FnMut(String) + Send + 'static,
    current: Arc<AtomicU64>,
    monitored: Arc<Mutex<Option<Session>>>,
) -> Res<mpsc::Sender<PendingReply>> {
    let (sender, receiver) = mpsc::channel::<PendingReply>();
    thread::Builder::new()
        .name("uia-cli-replies".into())
        .spawn(move || {
            let mut pending = Vec::new();
            let mut watches: Vec<ActiveWatch> = Vec::new();
            let mut monitor = TargetMonitor::default();
            loop {
                match receiver.recv_timeout(Duration::from_millis(25)) {
                    Ok(request) => pending.push(request),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                if let Some(notice) = monitor.check(&monitored) {
                    print(notice);
                }
                pending.retain_mut(
                    |PendingReply {
                         request,
                         path,
                         watch,
                     }| {
                        if request.session != current.load(Ordering::Acquire) {
                            return false;
                        }
                        let reply = match request.reply.try_recv() {
                            Ok(reply) => reply,
                            Err(mpsc::TryRecvError::Empty) => return true,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                Err("The UIA worker has stopped.".into())
                            }
                        };
                        if request.session == current.load(Ordering::Acquire) {
                            if let Some(stream) = watch.take()
                                && matches!(&reply, Ok(LiveReply::Watching(_)))
                            {
                                if stream.is_active() {
                                    let log =
                                        path.take().and_then(|path| match File::create(&path) {
                                            Ok(_) => Some(path),
                                            Err(error) => {
                                                print(safe(&format!(
                                                    "Could not open watch log {:?}: {error}",
                                                    path.display()
                                                )));
                                                None
                                            }
                                        });
                                    if let Ok(info) = reply {
                                        print(live_text(request.id, info));
                                    }
                                    watches.push(ActiveWatch {
                                        session: request.session,
                                        stream,
                                        log,
                                    });
                                }
                                return false;
                            }
                            let output = match live_output(request.id, reply, path.as_deref()) {
                                Ok(text) => text.or_else(|| {
                                    path.as_ref().map(|path| {
                                        format!(
                                            "#{} Saved to {}.",
                                            request.id,
                                            safe(&path.display().to_string())
                                        )
                                    })
                                }),
                                Err(error) => Some(safe(&error)),
                            };
                            if let Some(output) = output {
                                print(output);
                            }
                        }
                        false
                    },
                );
                watches.retain_mut(|watch| {
                    if watch.session != current.load(Ordering::Acquire) || !watch.stream.is_active()
                    {
                        return false;
                    }
                    for _ in 0..16 {
                        let update = match watch.stream.updates.try_recv() {
                            Ok(update) => update,
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => return false,
                        };
                        if watch.session != current.load(Ordering::Acquire)
                            || !watch.stream.is_active()
                        {
                            return false;
                        }
                        let output = watch_text(update);
                        if let Some(path) = &watch.log {
                            match OpenOptions::new()
                                .append(true)
                                .open(path)
                                .and_then(|mut file| writeln!(file, "{output}"))
                            {
                                Ok(()) => continue,
                                Err(error) => {
                                    print(safe(&format!(
                                        "Could not write watch log {:?}: {error}",
                                        path.display()
                                    )));
                                    watch.log = None;
                                }
                            }
                        }
                        print(output);
                    }
                    true
                });
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(sender)
}

fn handle_line(
    shell: &mut Shell,
    line: &str,
    reporter: &mpsc::Sender<PendingReply>,
    interactive: bool,
) -> bool {
    let (command, path) = match split_redirection(line) {
        Ok(parts) => parts,
        Err(error) => {
            eprintln!("{error}");
            return true;
        }
    };
    match parse(command)
        .map_err(|error| format!("{error} Type help for usage."))
        .and_then(|cmd| cmd.map(|cmd| shell.command(cmd, interactive)).transpose())
    {
        Ok(Some(Outcome::Quit)) if path.is_some() => {
            eprintln!("The quit command has no output to redirect.")
        }
        Ok(Some(Outcome::Quit)) => return false,
        Ok(Some(Outcome::Text(output))) => {
            if let Some(path) = path {
                if let Err(error) = save_output(path, &output) {
                    eprintln!("{}", safe(&error));
                }
            } else {
                println!("{output}");
            }
        }
        Ok(Some(Outcome::Live(request))) => {
            let id = request.id;
            if interactive {
                println!("#{id} Pending…");
                if reporter
                    .send(PendingReply {
                        request,
                        path: path.map(Path::to_path_buf),
                        watch: None,
                    })
                    .is_err()
                {
                    eprintln!("The reply reporter stopped.");
                }
            } else {
                let response = request
                    .reply
                    .recv_timeout(Duration::from_secs(15))
                    .unwrap_or_else(|error| {
                        Err(match error {
                            mpsc::RecvTimeoutError::Timeout => "The UIA worker is still busy.",
                            mpsc::RecvTimeoutError::Disconnected => "The UIA worker has stopped.",
                        }
                        .into())
                    });
                match live_output(id, response, path) {
                    Ok(Some(text)) => println!("{text}"),
                    Ok(None) => {}
                    Err(error) if path.is_none() => println!("{}", safe(&error)),
                    Err(error) => eprintln!("{}", safe(&error)),
                }
            }
        }
        Ok(Some(Outcome::Watch(request, stream))) => {
            if interactive {
                println!("#{} Pending…", request.id);
            }
            if reporter
                .send(PendingReply {
                    request,
                    path: path.map(Path::to_path_buf),
                    watch: Some(stream),
                })
                .is_err()
            {
                eprintln!("The reply reporter stopped.");
            }
        }
        Ok(None) => {}
        Err(error) => eprintln!("{}", safe(&error)),
    }
    true
}

fn last_target_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("uiaui").join("last-target.json"))
}

/// Records the target so `attach last` can find it in a later session.
fn remember(spec: &TargetSpec) {
    let Some(path) = last_target_path() else {
        return;
    };
    if let (Some(directory), Ok(bytes)) = (path.parent(), serde_json::to_vec_pretty(spec)) {
        let _ = std::fs::create_dir_all(directory).and_then(|()| std::fs::write(&path, bytes));
    }
}

fn recall() -> Res<TargetSpec> {
    let path = last_target_path().ok_or("No previous target is recorded.")?;
    let bytes = std::fs::read(path).map_err(|_| "No previous target is recorded.")?;
    serde_json::from_slice(&bytes).map_err(|_| "The recorded previous target is unreadable.".into())
}

fn startup_config(mut args: impl Iterator<Item = String>) -> Res<Option<Config>> {
    let mut config = Config::default();
    while let Some(arg) = args.next() {
        let interval = match arg.as_str() {
            "--reconcile-min" => &mut config.reconcile_min,
            "--reconcile-max" => &mut config.reconcile_max,
            "--tree-view" => {
                config.tree_view = match args.next().as_deref() {
                    Some("raw") => TreeView::Raw,
                    Some("control") => TreeView::Control,
                    _ => return Err("Expected raw or control after --tree-view.".into()),
                };
                continue;
            }
            "--no-reconnect" => {
                config.reconnect = false;
                continue;
            }
            "--help" | "-h" => return Ok(None),
            _ => {
                return Err(format!(
                    "Unknown option {}. Use --help for usage.",
                    safe(&arg)
                ));
            }
        };
        let seconds = args
            .next()
            .and_then(|n| n.parse().ok())
            .ok_or("Expected a reconciliation interval in seconds.")?;
        *interval = Duration::from_secs(seconds);
    }
    Ok(Some(config))
}

pub fn run() -> Res<()> {
    let Some(config) = startup_config(std::env::args().skip(1))? else {
        println!("{USAGE}\n\n{HELP}");
        return Ok(());
    };
    let mut shell = Shell {
        backend: Backend::with_config(config)?,
        picker: None,
        targets: Vec::new(),
        page: None,
        current: Arc::new(AtomicU64::new(0)),
        monitored: Arc::new(Mutex::new(None)),
    };
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        let reporter = reporter(
            |output| println!("{output}"),
            Arc::clone(&shell.current),
            Arc::clone(&shell.monitored),
        )?;
        for line in io::stdin().lock().lines() {
            if !handle_line(
                &mut shell,
                &line.map_err(|e| e.to_string())?,
                &reporter,
                false,
            ) {
                break;
            }
        }
        return Ok(());
    }
    let mut editor = DefaultEditor::new().map_err(|error| error.to_string())?;
    let mut printer = editor
        .create_external_printer()
        .map_err(|error| error.to_string())?;
    let reporter = reporter(
        move |output| {
            let _ = printer.print(format!("{output}\n"));
        },
        Arc::clone(&shell.current),
        Arc::clone(&shell.monitored),
    )?;
    println!("UIA Inspector · Type help for commands.");
    loop {
        match editor.readline("uiaui> ") {
            Ok(line) => {
                editor
                    .add_history_entry(line.as_str())
                    .map_err(|error| error.to_string())?;
                if !handle_line(&mut shell, &line, &reporter, true) {
                    break;
                }
            }
            Err(ReadlineError::Interrupted) => continue,
            Err(ReadlineError::Eof) => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    shell.current.store(0, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_discovery_and_event_controls() {
        assert_eq!(parse("pause"), Ok(Some(Command::Discovery(false))));
        assert_eq!(parse("RESUME"), Ok(Some(Command::Discovery(true))));
        assert_eq!(parse("events OFF"), Ok(Some(Command::Events(false))));
        assert_eq!(parse("events on"), Ok(Some(Command::Events(true))));
        assert_eq!(parse("reconnect OFF"), Ok(Some(Command::Reconnect(false))));
        assert_eq!(parse("reconnect on"), Ok(Some(Command::Reconnect(true))));
        assert_eq!(parse("attach LAST"), Ok(Some(Command::AttachLast)));
        assert_eq!(parse("a last"), Ok(Some(Command::AttachLast)));
        for command in [
            "reconnect",
            "reconnect maybe",
            "attach first",
            "pause now",
            "resume now",
            "events",
            "events off now",
            "events maybe",
        ] {
            assert!(parse(command).is_err(), "{command}");
        }
    }

    #[test]
    fn startup_tree_view_defaults_to_raw_and_accepts_control() {
        let config = |args: &[&str]| startup_config(args.iter().map(|arg| (*arg).to_owned()));
        assert_eq!(config(&[]).unwrap().unwrap().tree_view, TreeView::Raw);
        assert_eq!(
            config(&["--tree-view", "raw"]).unwrap().unwrap().tree_view,
            TreeView::Raw
        );
        let control = config(&["--tree-view", "control", "--reconcile-min", "3"])
            .unwrap()
            .unwrap();
        assert_eq!(control.tree_view, TreeView::Control);
        assert_eq!(control.reconcile_min, Duration::from_secs(3));
        assert!(config(&[]).unwrap().unwrap().reconnect);
        assert!(!config(&["--no-reconnect"]).unwrap().unwrap().reconnect);
        assert!(config(&["--tree-view"]).is_err());
        assert!(config(&["--tree-view", "content"]).is_err());
    }

    #[test]
    fn parses_pick_commands_without_extra_arguments() {
        assert_eq!(
            parse("PiCk WINDOW"),
            Ok(Some(Command::Pick(PickKind::Window)))
        );
        assert_eq!(
            parse("pick ELEMENT"),
            Ok(Some(Command::Pick(PickKind::Element)))
        );
        assert!(parse("pick").is_err());
        assert!(parse("pick window 1").is_err());
        assert!(parse("pick element 1").is_err());
    }

    #[test]
    fn formats_a_pick_with_its_element_id_and_path() {
        let row = |id, parent, name: &str, kind: &str| {
            Arc::new(Element {
                id,
                parent,
                window: 1,
                name: Some(name.into()),
                automation_id: None,
                control_type: Some(kind.into()),
                visibility: Visibility::Unknown,
                discovered_at: std::time::SystemTime::UNIX_EPOCH,
                validated_at: None,
            })
        };
        let path = [
            row(1, None, "Settings", "Window"),
            row(9, Some(1), "Save", "Button"),
        ];
        assert_eq!(
            picked_element_text(9, &path),
            "Picked element [#9]\nAncestor path (root to element)\n  [#1] Window \"Settings\"\n  [#9] Button \"Save\""
        );
    }

    #[test]
    fn keeps_search_text_and_validates_element_arguments() {
        assert_eq!(
            parse(" search  File   Name "),
            Ok(Some(Command::Search(
                Cow::Borrowed("File   Name"),
                SearchFilter::default(),
                SearchOrder::Relevance,
            )))
        );
        assert_eq!(
            parse("inspect 42 --details"),
            Ok(Some(Command::Inspect(Selector::Id(42), true)))
        );
        assert_eq!(parse("children"), Ok(Some(Command::Children(None))));
        assert_eq!(parse("dump"), Ok(Some(Command::Dump(None))));
        assert_eq!(
            parse("dump 42"),
            Ok(Some(Command::Dump(Some(Selector::Id(42)))))
        );
        assert!(parse("dump 42 extra").is_err());
        assert!(parse("refresh 0").is_err());
        assert!(parse("inspect 42 --details extra").is_err());
        assert!(parse("attach 2 extra").is_err());
    }

    #[test]
    fn parses_redirection_with_quoted_paths_and_search_text() {
        let (command, path) =
            split_redirection(r#"search "Score > 50" > "results folder\search.txt""#).unwrap();
        assert_eq!(
            parse(command),
            Ok(Some(Command::Search(
                Cow::Borrowed("Score > 50"),
                SearchFilter::default(),
                SearchOrder::Relevance,
            )))
        );
        assert_eq!(path, Some(Path::new(r"results folder\search.txt")));
        assert_eq!(
            split_redirection("dump>tree.txt"),
            Ok(("dump", Some(Path::new("tree.txt")))),
        );
        assert_eq!(
            split_redirection(r#"search "Score > 50""#),
            Ok((r#"search "Score > 50""#, None)),
        );
        for line in [
            "> out.txt",
            "dump >",
            "dump >> out.txt",
            "dump > a > b",
            "dump > a b",
            "dump > \"open",
        ] {
            assert!(split_redirection(line).is_err(), "{line}");
        }
    }

    #[test]
    fn filters_select_by_fields_and_bulk_is_only_enabled_for_highlight() {
        let filter = SearchFilter {
            aid: Some("Save > All"),
            name: None,
            types: vec!["Button"],
            exact: true,
            ..SearchFilter::default()
        };
        let (command, path) =
            split_redirection(r#"highlight --aid "Save > All" --type Button --exact > report.txt"#)
                .unwrap();
        assert_eq!(
            parse(command),
            Ok(Some(Command::Highlight(Selector::Filter(filter), false)))
        );
        assert_eq!(path, Some(Path::new("report.txt")));
        assert_eq!(
            parse(r#"inspect --name "Main menu" --details"#),
            Ok(Some(Command::Inspect(
                Selector::Filter(SearchFilter {
                    name: Some("Main menu"),
                    ..SearchFilter::default()
                }),
                true
            )))
        );
        for line in [
            "search --aid",
            "search --exact",
            "search --typo X",
            "search --aid A --aid B",
            "highlight 4 --aid A",
            "inspect --details",
            "dump --exact",
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
        assert!(!can_select(0, true));
        assert!(can_select(1, false));
        assert!(!can_select(2, false));
        assert!(can_select(2, true));
    }

    #[test]
    fn parses_repeatable_types_and_windows_with_freshness() {
        assert_eq!(
            parse("search Save --type Button --type Edit --window 1 --window 4 --freshness STALE"),
            Ok(Some(Command::Search(
                Cow::Borrowed("Save"),
                SearchFilter {
                    types: vec!["Button", "Edit"],
                    windows: vec![1, 4],
                    freshness: Some(FreshnessFilter::Stale),
                    ..SearchFilter::default()
                },
                SearchOrder::Relevance,
            )))
        );
        for invalid in [
            "search --type",
            "search --window 0",
            "search --window --type Button",
            "search --freshness old",
            "search --freshness",
            "search --freshness current --freshness stale",
            "inspect 4 --window 1",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn parses_visibility_without_collapsing_off_screen_and_unknown() {
        for (value, visibility) in [
            ("on-screen", Visibility::OnScreen),
            ("OFF-SCREEN", Visibility::OffScreen),
            ("unknown", Visibility::Unknown),
        ] {
            let command = format!("search --visibility {value}");
            let Ok(Some(Command::Search(_, filter, _))) = parse(&command) else {
                panic!("Expected a search for {value}.");
            };
            assert_eq!(filter.visibility, Some(visibility));
        }
        assert!(parse("search --visibility").is_err());
        assert!(parse("search --visibility hidden").is_err());
        assert!(parse("search --visibility unknown --visibility off-screen").is_err());
    }

    #[test]
    fn parses_search_order_and_keeps_it_out_of_element_selectors() {
        for (value, order) in [
            ("relevance", SearchOrder::Relevance),
            ("NAME", SearchOrder::Name),
            ("aid", SearchOrder::AutomationId),
            ("type", SearchOrder::ControlType),
        ] {
            let command = format!("search --type Button --sort {value}");
            assert!(
                matches!(parse(&command), Ok(Some(Command::Search(_, _, parsed))) if parsed == order)
            );
        }
        for invalid in [
            "search --sort",
            "search --sort date",
            "search --sort aid --sort name",
            "inspect --sort name",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn parses_hold_and_explicit_clear() {
        assert_eq!(
            parse("h 17 --hold"),
            Ok(Some(Command::Highlight(Selector::Id(17), true)))
        );
        assert_eq!(
            parse("h 17"),
            Ok(Some(Command::Highlight(Selector::Id(17), false)))
        );
        assert_eq!(parse("unhighlight"), Ok(Some(Command::Unhighlight)));
        assert!(parse("inspect 17 --hold").is_err());
    }

    #[test]
    fn parses_watch_fields_intervals_and_stops() {
        assert_eq!(parse("watch"), Ok(Some(Command::Watch(None))));
        let (command, path) = split_redirection(r#"watch --aid Save --exact --fields "bounds, selected" --interval 250 > "changes log.txt""#).unwrap();
        assert_eq!(path, Some(Path::new("changes log.txt")));
        assert_eq!(
            parse(command),
            Ok(Some(Command::Watch(Some((
                Selector::Filter(SearchFilter {
                    aid: Some("Save"),
                    exact: true,
                    ..SearchFilter::default()
                }),
                WatchOptions {
                    fields: vec!["Bounds".into(), "Selected".into()],
                    interval: Duration::from_millis(250)
                },
            )))))
        );
        assert_eq!(parse("unwatch all"), Ok(Some(Command::Unwatch(None))));
        assert_eq!(parse("unwatch 17"), Ok(Some(Command::Unwatch(Some(17)))));
        for invalid in [
            "watch --fields bounds",
            "watch 17 --interval 10",
            "watch 17 --fields bounds,",
            "unwatch",
        ] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn aliases_use_the_same_parser_for_filters_and_redirection() {
        for (short, full) in [
            ("t", "targets"),
            ("a 3", "attach 3"),
            ("dt", "detach"),
            (
                "s text editor --type Edit",
                "search text editor --type Edit",
            ),
            ("m", "more"),
            ("c 2", "children 2"),
            ("d --name Settings", "dump --name Settings"),
            ("i 4 --details", "inspect 4 --details"),
            ("H --aid Save --exact", "highlight --aid Save --exact"),
            ("r --type Button", "refresh --type Button"),
            ("ST", "status"),
            ("diag", "diagnostics"),
            ("?", "help"),
            ("q", "quit"),
            ("exit", "quit"),
        ] {
            assert_eq!(parse(short), parse(full), "{short}");
            assert!(parse(short).is_ok(), "{short}");
        }
        let (short, path) =
            split_redirection(r#"h --name "Save All" > "result file.txt""#).unwrap();
        assert_eq!(parse(short), parse(r#"highlight --name "Save All""#));
        assert_eq!(path, Some(Path::new("result file.txt")));
        assert_eq!(parse("h --aid"), parse("highlight --aid"));
    }

    #[test]
    fn dump_indents_folding_levels_and_limits_subtree_output() {
        let row = |id, parent, name: &str, automation_id: Option<&str>, state| {
            (
                Arc::new(Element {
                    id,
                    parent,
                    window: 1,
                    name: Some(name.into()),
                    automation_id: automation_id.map(str::to_owned),
                    control_type: None,
                    visibility: Visibility::Unknown,
                    discovered_at: std::time::SystemTime::UNIX_EPOCH,
                    validated_at: None,
                }),
                state,
            )
        };
        let snapshot = [
            row(1, None, "Window", None, Freshness::Indexed),
            row(2, Some(1), "First", None, Freshness::Indexed),
            row(3, Some(1), "Last", None, Freshness::Indexed),
            row(4, Some(2), "Leaf\nname", Some("leaf"), Freshness::Stale),
            row(5, Some(3), "Other", Some("other leaf"), Freshness::Indexed),
            row(6, None, "Another window", None, Freshness::Indexed),
        ];
        let (full, count) = render_tree(&snapshot, None).unwrap();
        assert_eq!(count, 6);
        assert_eq!(
            full.lines().collect::<Vec<_>>(),
            [
                "[#1] Element \"Window\"",
                "  [#2] Element \"First\"",
                "    [#4] Element \"Leaf name\"  aid=leaf  [stale]",
                "  [#3] Element \"Last\"",
                "    [#5] Element \"Other\"  aid=\"other leaf\"",
                "[#6] Element \"Another window\"",
                "",
            ]
        );
        let (subtree, count) = render_tree(&snapshot, Some(2)).unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            subtree,
            "[#2] Element \"First\"\n  [#4] Element \"Leaf name\"  aid=leaf  [stale]\n\n"
        );
        assert!(render_tree(&snapshot, Some(42)).is_err());
    }
}
