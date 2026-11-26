use rustyline::{DefaultEditor, ExternalPrinter, error::ReadlineError};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{self, BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use uiaui::{
    Backend, Config, Connection, Element, ElementId, Freshness, LiveReply, Request, Results, Scope,
    SearchFilter, Session, Status, Target, Timing,
};

const PAGE_SIZE: usize = 20;
const TREE_INDENT: &str = "  ";
const HELP: &str = "\
targets, t                        List processes and their windows
attach, a <number>                Attach to a target from the latest list
detach, dt                        End the current session
search, s [text] [filters]        Search indexed Names and AutomationIds
more, m                           Show the next page of results
children, c [selector]            Show indexed roots or an element's children
dump, d [selector]                Print the indexed tree or an element's subtree
inspect, i <selector> [--details] Read live properties and supported patterns
highlight, h <selector> [--hold]  Highlight matches for two seconds or track them
unhighlight                      Clear the highlight
refresh, r [selector]             Queue a refresh of the scope or a branch
status, st                        Show coverage and freshness
diagnostics, diag                 Show timings, events, and recent errors
Selectors accept an element ID or filters: --aid VALUE --name VALUE --type TYPE
Add --exact for full Name/AutomationId matches. Quote values containing spaces.
<command> > <file>                Write formatted output to a UTF-8 file
help, ?                           Show commands
quit, q, exit                     Exit the inspector";

type Res<T> = Result<T, String>;

#[derive(Debug, PartialEq, Eq)]
enum Command<'a> {
    Targets,
    Attach(usize),
    Detach,
    Search(Cow<'a, str>, SearchFilter<'a>),
    More,
    Children(Option<Selector<'a>>),
    Dump(Option<Selector<'a>>),
    Inspect(Selector<'a>, bool),
    Highlight(Selector<'a>, bool),
    Unhighlight,
    Refresh(Option<Selector<'a>>),
    Status,
    Diagnostics,
    Help,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selector<'a> {
    Id(ElementId),
    Filter(SearchFilter<'a>),
}

#[derive(Default)]
struct Arguments<'a> {
    positional: Vec<&'a str>,
    filter: SearchFilter<'a>,
    special: bool,
    used_options: bool,
}

fn arguments<'a>(mut rest: &'a str, special: Option<&str>) -> Res<Arguments<'a>> {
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
            "--type" => &mut args.filter.control_type,
            "--exact" => return Err("Duplicate option --exact.".into()),
            option if Some(option) == special => {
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
        let (value, _) = next_argument(&mut rest)?
            .filter(|(value, quoted)| {
                !value.trim().is_empty() && (*quoted || !value.starts_with("--"))
            })
            .ok_or_else(|| format!("Expected a value after {word}."))?;
        *field = Some(value);
    }
    Ok(args)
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

impl Arguments<'_> {
    fn has_filters(&self) -> bool {
        self.filter.aid.is_some()
            || self.filter.name.is_some()
            || self.filter.control_type.is_some()
    }
}

fn selector<'a>(args: &Arguments<'a>) -> Res<Option<Selector<'a>>> {
    match args.positional.as_slice() {
        [] if args.has_filters() => Ok(Some(Selector::Filter(args.filter))),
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
        "attach" => Command::Attach(
            rest.parse::<usize>()
                .ok()
                .filter(|i| *i > 0)
                .ok_or_else(bad_args)?,
        ),
        "detach" if rest.is_empty() => Command::Detach,
        "search" => {
            let args = arguments(rest, None)?;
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
            Command::Search(query, args.filter)
        }
        "more" if rest.is_empty() => Command::More,
        "children" => Command::Children(selector(&arguments(rest, None)?)?),
        "dump" => Command::Dump(selector(&arguments(rest, None)?)?),
        "inspect" => {
            let args = arguments(rest, Some("--details"))?;
            Command::Inspect(
                selector(&args)?.ok_or("Inspect requires an element ID or filter.")?,
                args.special,
            )
        }
        "highlight" => {
            let args = arguments(rest, Some("--hold"))?;
            Command::Highlight(
                selector(&args)?.ok_or("Highlight requires an element ID or filter.")?,
                args.special,
            )
        }
        "unhighlight" if rest.is_empty() => Command::Unhighlight,
        "refresh" => Command::Refresh(selector(&arguments(rest, None)?)?),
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
    targets: Vec<Target>,
    page: Option<Page>,
    current: Arc<AtomicU64>,
}

enum Outcome {
    Text(String),
    Live(Request),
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

    fn command(&mut self, command: Command<'_>) -> Res<Outcome> {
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
                self.current.store(session.id(), Ordering::Release);
                self.page = None;
                format!(
                    "Attaching to {} (PID {}). Indexing runs in the background.",
                    safe(&session.target().label),
                    session.target().pid
                )
            }
            Command::Detach => {
                self.current.store(0, Ordering::Release);
                self.backend.detach()?;
                self.page = None;
                "Detached.".into()
            }
            Command::Search(query, filter) => {
                let session = self.session()?;
                let rows = session.search_with(&query, filter);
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
            Command::Status => self
                .backend
                .session()
                .map_or_else(|| "No target attached.".into(), status_text),
            Command::Diagnostics => diagnostics_text(self.session()?),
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
            Command::Refresh(selector) => {
                let Some(ids) = self.select(selector, false)? else {
                    return Ok(self.selection_text());
                };
                return self
                    .backend
                    .refresh(ids.first().copied())
                    .map(Outcome::Live);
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

fn status_text(session: &Session) -> String {
    let status = session.status();
    let state = match status.connection {
        Connection::Indexing => "Indexing (partial coverage)",
        Connection::Refreshing => "Refreshing changed areas",
        Connection::Current => "Current",
        Connection::Unavailable => "Target unavailable (cached results are stale)",
        Connection::Detached => "Detached",
    };
    let mut output = format!(
        "{} (PID {}) · {state} · {} indexed · {} pending",
        safe(&session.target().label),
        session.target().pid,
        status.indexed,
        status.pending
    );
    if status.event_warning {
        output.push_str("\nSome UIA event subscriptions failed. Reconciliation is active.");
    }
    if let Some(error) = status.error {
        let _ = write!(output, "\n{}", safe(&error));
    }
    output
}

fn diagnostics_text(session: &Session) -> String {
    let data = session.diagnostics();
    let mut output = status_text(session);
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
    }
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
}

fn reporter(
    mut printer: impl ExternalPrinter + Send + 'static,
    current: Arc<AtomicU64>,
) -> Res<mpsc::Sender<PendingReply>> {
    let (sender, receiver) = mpsc::channel::<PendingReply>();
    thread::Builder::new()
        .name("uia-cli-replies".into())
        .spawn(move || {
            let mut pending = Vec::new();
            loop {
                match receiver.recv_timeout(Duration::from_millis(25)) {
                    Ok(request) => pending.push(request),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                pending.retain(|PendingReply { request, path }| {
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
                            let _ = printer.print(format!("{output}\n"));
                        }
                    }
                    false
                });
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(sender)
}

fn handle_line(
    shell: &mut Shell,
    line: &str,
    reporter: Option<&mpsc::Sender<PendingReply>>,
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
        .and_then(|cmd| cmd.map(|cmd| shell.command(cmd)).transpose())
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
            if let Some(reporter) = reporter {
                println!("#{id} Pending…");
                if reporter
                    .send(PendingReply {
                        request,
                        path: path.map(Path::to_path_buf),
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
        Ok(None) => {}
        Err(error) => eprintln!("{}", safe(&error)),
    }
    true
}

pub fn run() -> Res<()> {
    let mut config = Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let interval = match arg.as_str() {
            "--reconcile-min" => &mut config.reconcile_min,
            "--reconcile-max" => &mut config.reconcile_max,
            "--help" | "-h" => {
                println!("uiaui [--reconcile-min SECONDS] [--reconcile-max SECONDS]\n\n{HELP}");
                return Ok(());
            }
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
    let mut shell = Shell {
        backend: Backend::with_config(config)?,
        targets: Vec::new(),
        page: None,
        current: Arc::new(AtomicU64::new(0)),
    };
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        for line in io::stdin().lock().lines() {
            if !handle_line(&mut shell, &line.map_err(|e| e.to_string())?, None) {
                break;
            }
        }
        return Ok(());
    }
    let mut editor = DefaultEditor::new().map_err(|error| error.to_string())?;
    let printer = editor
        .create_external_printer()
        .map_err(|error| error.to_string())?;
    let reporter = reporter(printer, Arc::clone(&shell.current))?;
    println!("UIA Inspector · Type help for commands.");
    loop {
        match editor.readline("uiaui> ") {
            Ok(line) => {
                editor
                    .add_history_entry(line.as_str())
                    .map_err(|error| error.to_string())?;
                if !handle_line(&mut shell, &line, Some(&reporter)) {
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
    fn keeps_search_text_and_validates_element_arguments() {
        assert_eq!(
            parse(" search  File   Name "),
            Ok(Some(Command::Search(
                Cow::Borrowed("File   Name"),
                SearchFilter::default()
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
                SearchFilter::default()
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
            control_type: Some("Button"),
            exact: true,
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
