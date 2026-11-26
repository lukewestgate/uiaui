use rustyline::{DefaultEditor, ExternalPrinter, error::ReadlineError};
use std::fmt::Write as _;
use std::io::{self, BufRead, IsTerminal};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use uiaui::{
    Backend, Config, Connection, Element, ElementId, Freshness, LiveReply, Request, Results, Scope,
    Session, Target, Timing,
};

const PAGE_SIZE: usize = 20;
const HELP: &str = "\
targets                  List processes and their windows
attach <number>          Attach to a target from the latest list
detach                   End the current session
search [text]            Search indexed Names and AutomationIds
more                     Show the next page of results
children [id]            Show indexed roots or an element's children
inspect <id> [--details] Read live properties and optional patterns
highlight <id>           Highlight current bounds for two seconds
refresh [id]             Queue a refresh of the scope or a branch
status                   Show coverage and freshness
diagnostics              Show timings, events, and recent errors
help                     Show commands
quit                     Exit the inspector";

type Res<T> = Result<T, String>;

#[derive(Debug, PartialEq, Eq)]
enum Command<'a> {
    Targets,
    Attach(usize),
    Detach,
    Search(&'a str),
    More,
    Children(Option<ElementId>),
    Inspect(ElementId, bool),
    Highlight(ElementId),
    Refresh(Option<ElementId>),
    Status,
    Diagnostics,
    Help,
    Quit,
}

fn parse(line: &str) -> Res<Option<Command<'_>>> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let bad_args = || format!("Invalid arguments for {verb}. Type help for usage.");
    let command = match verb.to_ascii_lowercase().as_str() {
        "targets" if rest.is_empty() => Command::Targets,
        "attach" => Command::Attach(
            rest.parse::<usize>()
                .ok()
                .filter(|i| *i > 0)
                .ok_or_else(bad_args)?,
        ),
        "detach" if rest.is_empty() => Command::Detach,
        "search" => Command::Search(rest),
        "more" if rest.is_empty() => Command::More,
        "children" => Command::Children(optional_id(rest)?),
        "inspect" => {
            let mut words = rest.split_whitespace();
            let id = element_id(words.next().unwrap_or_default())?;
            let details = match (words.next(), words.next()) {
                (None, None) => false,
                (Some("--details"), None) => true,
                _ => return Err(bad_args()),
            };
            Command::Inspect(id, details)
        }
        "highlight" => Command::Highlight(element_id(rest)?),
        "refresh" => Command::Refresh(optional_id(rest)?),
        "status" if rest.is_empty() => Command::Status,
        "diagnostics" if rest.is_empty() => Command::Diagnostics,
        "help" if rest.is_empty() => Command::Help,
        "quit" | "exit" if rest.is_empty() => Command::Quit,
        _ => return Err("Unknown command or extra arguments. Type help for usage.".into()),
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

fn optional_id(value: &str) -> Res<Option<ElementId>> {
    if value.is_empty() {
        Ok(None)
    } else {
        element_id(value).map(Some)
    }
}

struct Page {
    rows: Results,
    offset: usize,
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
            Command::Search(query) => {
                let session = self.session()?;
                let rows = session.search(query);
                self.page = Some(Page { rows, offset: 0 });
                self.page_text()
            }
            Command::Children(parent) => {
                let session = self.session()?;
                if let Some(parent) = parent
                    && session.element(parent).is_none()
                {
                    return Err("Unknown element ID.".into());
                }
                let rows = session.children(parent);
                self.page = Some(Page { rows, offset: 0 });
                self.page_text()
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
            Command::Inspect(id, details) => {
                return self.backend.inspect(id, details).map(Outcome::Live);
            }
            Command::Highlight(id) => return self.backend.highlight(id).map(Outcome::Live),
            Command::Refresh(id) => return self.backend.refresh(id).map(Outcome::Live),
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
        let mut output = String::new();
        for (row, _) in &page.rows.rows[page.offset..end] {
            let freshness = match session.entry(row.id) {
                None => "unavailable",
                Some((_, Freshness::Stale)) => "stale",
                Some((current, Freshness::Indexed))
                    if (current.name != row.name
                        || current.automation_id != row.automation_id
                        || current.control_type != row.control_type) =>
                {
                    "stale"
                }
                Some(_) => "indexed",
            };
            let _ = writeln!(
                output,
                "{:>5}  {:<14}  {:<11}  {}  AutomationId={}  parent={}  window={}",
                row.id,
                property(row.control_type.as_deref()),
                freshness,
                property(row.name.as_deref()),
                property(row.automation_id.as_deref()),
                row.parent.map_or("—".into(), |id| id.to_string()),
                row.window
            );
        }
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
        if status.partial || status.pending > 0 {
            output.push_str(
                "\nThe index is incomplete or refreshing. Run the query again for updates.",
            );
        }
        if let Some(error) = status.error {
            let _ = write!(output, "\n{}", safe(&error));
        }
        output
    }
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

fn live_text(id: u64, response: Res<LiveReply>) -> String {
    match response {
        Ok(LiveReply::Inspection(inspection)) => {
            let Element {
                id: element,
                name,
                automation_id,
                control_type,
                ..
            } = inspection.element;
            let mut output = format!(
                "#{id} Element {element}\nName           {}\nAutomationId   {}\nControl type   {}",
                property(name.as_deref()),
                property(automation_id.as_deref()),
                property(control_type.as_deref())
            );
            for (label, value) in inspection.properties {
                let _ = write!(output, "\n{label:<22} {}", property(value.as_deref()));
            }
            if !inspection.patterns.is_empty() {
                let _ = write!(
                    output,
                    "\nSupported patterns     {}",
                    inspection.patterns.join(", ")
                );
            }
            output
        }
        Ok(LiveReply::RefreshQueued) => format!("#{id} Refresh queued."),
        Ok(LiveReply::Highlighted(duration)) => {
            format!("#{id} Highlighted for {} seconds.", duration.as_secs())
        }
        Err(error) => format!("#{id} {}", safe(&error)),
    }
}

fn reporter(
    mut printer: impl ExternalPrinter + Send + 'static,
    current: Arc<AtomicU64>,
) -> Res<mpsc::Sender<Request>> {
    let (sender, receiver) = mpsc::channel::<Request>();
    thread::Builder::new()
        .name("uia-cli-replies".into())
        .spawn(move || {
            let mut pending = Vec::<Request>::new();
            loop {
                match receiver.recv_timeout(Duration::from_millis(25)) {
                    Ok(request) => pending.push(request),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                pending.retain(|request| {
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
                        let _ = printer.print(format!("{}\n", live_text(request.id, reply)));
                    }
                    false
                });
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(sender)
}

fn handle_line(shell: &mut Shell, line: &str, reporter: Option<&mpsc::Sender<Request>>) -> bool {
    match parse(line).and_then(|cmd| cmd.map(|cmd| shell.command(cmd)).transpose()) {
        Ok(Some(Outcome::Quit)) => return false,
        Ok(Some(Outcome::Text(output))) => println!("{output}"),
        Ok(Some(Outcome::Live(request))) => {
            let id = request.id;
            if let Some(reporter) = reporter {
                println!("#{id} Pending…");
                if reporter.send(request).is_err() {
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
                println!("{}", live_text(id, response));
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
            Ok(Some(Command::Search("File   Name")))
        );
        assert_eq!(
            parse("inspect 42 --details"),
            Ok(Some(Command::Inspect(42, true)))
        );
        assert_eq!(parse("children"), Ok(Some(Command::Children(None))));
        assert!(parse("refresh 0").is_err());
        assert!(parse("inspect 42 --details extra").is_err());
        assert!(parse("attach 2 extra").is_err());
    }
}
