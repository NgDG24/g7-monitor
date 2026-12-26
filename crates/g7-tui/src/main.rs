//! g7-tui: an interactive terminal dashboard for a g7-monitor instance.
//! Raw mode, the alternate screen, and mouse capture are restored on every exit.

mod api;
mod app;
mod ui;

use std::io;
use std::time::Duration;

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use app::App;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Args {
    once: bool,
    help: bool,
    version: bool,
    url: Option<String>,
    token: Option<String>,
    interval: Option<u64>,
    logs: Option<String>,
    lines: Option<u32>,
    csv: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            once: false,
            help: false,
            version: false,
            url: None,
            token: None,
            interval: None,
            logs: None,
            lines: None,
            csv: false,
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut values = std::env::args().skip(1);
    while let Some(argument) = values.next() {
        match argument.as_str() {
            "--once" | "-1" => args.once = true,
            "-h" | "--help" => args.help = true,
            "-V" | "--version" => args.version = true,
            "--url" => args.url = Some(values.next().ok_or("--url needs a value")?),
            "--token" => args.token = Some(values.next().ok_or("--token needs a value")?),
            "--logs" => args.logs = Some(values.next().ok_or("--logs needs a unit name")?),
            "--lines" => {
                let value = values.next().ok_or("--lines needs a number")?;
                args.lines = Some(parse_lines(&value)?);
            }
            "--csv" => args.csv = true,
            "-i" | "--interval" => {
                let value = values.next().ok_or("--interval needs a number of seconds")?;
                args.interval = Some(parse_interval(&value)?);
            }
            other => {
                if let Some(value) = other.strip_prefix("--url=") {
                    args.url = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--token=") {
                    args.token = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--logs=") {
                    args.logs = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--lines=") {
                    args.lines = Some(parse_lines(value)?);
                } else if let Some(value) = other.strip_prefix("--interval=") {
                    args.interval = Some(parse_interval(value)?);
                } else {
                    return Err(format!("unknown argument: {other} (see --help)"));
                }
            }
        }
    }
    Ok(args)
}

fn parse_lines(value: &str) -> Result<u32, String> {
    let lines: u32 = value.parse().map_err(|_| format!("invalid --lines: {value}"))?;
    Ok(lines.clamp(1, 200))
}

fn parse_interval(value: &str) -> Result<u64, String> {
    let seconds: u64 = value.parse().map_err(|_| format!("invalid --interval: {value}"))?;
    Ok(seconds.clamp(1, 3600))
}

fn print_help() {
    println!(
        "g7-tui {VERSION} - interactive terminal dashboard for g7-monitor

USAGE:
    g7-tui                 Open the interactive four-tab dashboard
    g7-tui --once          Print a one-shot text report and exit
    g7-tui --logs UNIT     Print a service journal tail and exit
    g7-tui --csv           Print the daily CSV export URL

OPTIONS:
    --url URL          API base (default: G7_MONITOR_URL or http://127.0.0.1:8080)
    --token TOKEN      API token for the X-API-Token header (or G7_API_TOKEN)
    --interval N       Refresh period in seconds, 1..3600 (default: 5)
    --lines N          Journal lines with --logs, 1..200 (default: 40)
    -h, --help         Show this help
    -V, --version      Show the version

GLOBAL KEYS:
    1/2/3/4, Tab     Select or cycle tabs; mouse clicks select header tabs
    p / r            Pause/resume live updates / refresh now
    ? / q            Help overlay / quit (Ctrl+C also quits)

TAB KEYS:
    [1] Overview: live power, network/disk throughput, and 24-hour charts
    [2] Hardware: s spin down HDD [y/N], f non-waking SMART refresh
    [3] Processes & Services:
        / live search; Enter locks; Esc clears; Up/Down scroll; c/g CPU/RAM sort
        Left/Right or j/k select service; l logs; Enter/x restart; u/d start/stop
        R/P reboot/shutdown; service and power actions require [y/N] confirmation
    [4] Energy & Billing:
        m EVN/fixed; t/T tier or fixed rate +/-500 VND
        b/B platform base +/-0.5 W; +/- extra load, 0..100 W in 5 W steps
        Log popup: Up/Down/PgUp/PgDn or mouse wheel, r refresh, Esc/q close

ENVIRONMENT:
    G7_MONITOR_URL     Default API base URL
    G7_API_TOKEN       Default API token (never printed)"
    );
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("g7-tui: {error}");
            std::process::exit(2);
        }
    };
    if args.help {
        print_help();
        return;
    }
    if args.version {
        println!("g7-tui {VERSION}");
        return;
    }

    let base = args.url.clone().unwrap_or_else(api::base_url);
    let token = args.token.clone().or_else(|| std::env::var("G7_API_TOKEN").ok());
    let client = api::Client::new(base).with_token(token);
    let mut app = App::new(client, args.interval.unwrap_or(5));

    if args.csv {
        println!("{}", app.client.export_url());
        return;
    }
    if let Some(unit) = args.logs.clone() {
        match app.client.logs(&unit, args.lines.unwrap_or(40)) {
            Ok(logs) if logs.lines.is_empty() => println!("no journal lines for {unit}"),
            Ok(logs) => {
                for line in logs.lines {
                    println!("{line}");
                }
            }
            Err(error) => {
                eprintln!("g7-tui: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.once {
        match app.once_report() {
            Ok(report) => print!("{report}"),
            Err(error) => {
                eprintln!("g7-tui: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
    if let Err(error) = run_tui(&mut app) {
        restore_terminal();
        eprintln!("g7-tui: {error}");
        std::process::exit(1);
    }
}

fn restore_terminal() {
    let _ = terminal::disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        crossterm::event::DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
}

fn run_tui(app: &mut App) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let result = (|| {
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            crossterm::event::EnableMouseCapture,
            crossterm::cursor::Hide
        )?;
        let backend = CrosstermBackend::new(io::stdout());
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;
        event_loop(&mut terminal, app)
    })();
    restore_terminal();
    result
}

fn event_loop<B: ratatui::backend::Backend>(terminal: &mut Terminal<B>, app: &mut App) -> io::Result<()> {
    terminal.draw(|frame| ui::draw(frame, app))?;
    app.refresh();
    loop {
        terminal.draw(|frame| ui::draw(frame, app))?;
        if event::poll(Duration::from_millis(200))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if app.on_key(key) {
                        break;
                    }
                }
                Event::Mouse(mouse) => {
                    let size = terminal.size()?;
                    app.on_mouse(mouse, size.width, size.height);
                }
                _ => {}
            }
        }
        if app.refresh_due() {
            app.refresh();
        }
    }
    Ok(())
}
