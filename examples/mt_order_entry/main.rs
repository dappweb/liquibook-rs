//! Manual order entry example, ported from the C++
//! `examples/mt_order_entry` program. See `README_ORDER_ENTRY.md` in the
//! repository root for the request syntax.
//!
//! Usage: `mt_order_entry [--mt] [script_file|-] [log_file]`
//!
//! Requests are read from the script file if one is given, otherwise from
//! the console, and the book callbacks are written to the log file, or to
//! standard output. Prompts always go to the console.
//!
//! Despite the `mt` in its name, the C++ program runs on a single thread:
//! requests are applied in order and each book reports its callbacks
//! synchronously before the next request is read. That is the default here.
//!
//! With `--mt` the same work runs as a three stage pipeline over `mpsc`
//! channels, producing the same output:
//!
//! - the producer thread owns all input. It reads the script and the
//!   console, handles `FILE` itself (prompting for and opening the new
//!   command file) and stops at `QUIT`. Each line is sent to the engine
//!   already upper-cased and split, along with the text to echo to the log.
//! - the engine thread owns the [`Market`] and applies requests in the order
//!   they were sent. Its log is a [`LogWriter`] feeding the logger thread.
//! - the logger thread owns the log file or standard output.
//!
//! Script lines are streamed without waiting. Before the producer touches
//! the console (the action prompt, a console read, the `FILE` prompt) it
//! waits until the engine has acknowledged every request sent so far, and
//! every log flush waits for the logger to write what came before it. The
//! engine also flushes the log before any console prompt or direct console
//! output of its own, so prompts and log lines interleave as they do on one
//! thread.

mod market;
mod order;
mod util;

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::ExitCode;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

use market::Market;
use util::{read_console_line, set_before_prompt, split};

/// Like `std::getline` followed by `good()`: the line, and false at end of
/// file or when the last line has no terminating newline.
fn read_file_line(reader: &mut impl BufRead) -> (String, bool) {
    let mut bytes = Vec::new();
    match reader.read_until(b'\n', &mut bytes) {
        Ok(_) => {
            let good = bytes.last() == Some(&b'\n');
            if good {
                bytes.pop();
            }
            (String::from_utf8_lossy(&bytes).into_owned(), good)
        }
        Err(_) => (String::new(), false),
    }
}

/// If input ends in a ';' be sure there's a space before it to simplify parsing.
fn space_semicolon(input: &mut String) {
    if input.len() > 1 && input.ends_with(';') {
        input.pop();
        if input.ends_with(' ') {
            input.pop();
        }
        input.push_str(" ;");
    }
}

fn print_file_help(out: &mut dyn Write) {
    let _ = write!(
        out,
        "(F)ile  Open or Close a command input file\n\
         \tArguments\n\
         \t\t<FileName>  Required if no file is open. Must not appear if file is open.\n\
         QUIT  Exit from this program.\n"
    );
}

fn print_action_prompt() {
    print!(
        "Action[{}\t(?)    help for more options and detail.\n\t(Quit) ]\n",
        Market::prompt()
    );
}

/// Command line settings and the opened files.
struct Setup {
    interactive: bool,
    command_file: Option<BufReader<File>>,
    log: Box<dyn Write + Send>,
    log_to_file: bool,
}

fn setup(args: &[String]) -> Result<Setup, ExitCode> {
    let mut interactive = true;
    let mut command_file = None;
    let mut log_to_file = false;
    if let Some(filename) = args.get(1) {
        if filename != "-" {
            match File::open(filename) {
                Ok(file) => command_file = Some(BufReader::new(file)),
                Err(_) => {
                    eprintln!("Can't open command file {filename}. Exiting.");
                    return Err(ExitCode::from(255));
                }
            }
            interactive = false;
        }
    }
    let log: Box<dyn Write + Send> = match args.get(2) {
        Some(filename) => match File::create(filename) {
            Ok(file) => {
                log_to_file = true;
                Box::new(BufWriter::new(file))
            }
            Err(_) => {
                eprintln!("Can't open log file {filename}. Exiting.");
                return Err(ExitCode::from(255));
            }
        },
        None => Box::new(io::stdout()),
    };
    Ok(Setup {
        interactive,
        command_file,
        log,
        log_to_file,
    })
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().collect();
    let multi_threaded = match args.iter().skip(1).position(|arg| arg == "--mt") {
        Some(index) => {
            args.remove(index + 1);
            true
        }
        None => false,
    };
    match setup(&args) {
        Ok(setup) if multi_threaded => run_multi_threaded(setup),
        Ok(setup) => run_single_threaded(setup),
        Err(code) => code,
    }
}

fn run_single_threaded(setup: Setup) -> ExitCode {
    let Setup {
        interactive,
        mut command_file,
        log,
        log_to_file,
    } = setup;
    let mut done = false;
    let mut prompt = true;
    let mut file_active = command_file.is_some();

    let mut market = Market::new(log);
    while !done {
        let mut input;
        if let (true, Some(reader)) = (file_active, &mut command_file) {
            let good;
            (input, good) = read_file_line(reader);
            if !good {
                if interactive {
                    input = "# Switching to console input.".to_string();
                    file_active = false;
                } else {
                    input = "# end of command file.".to_string();
                    done = true;
                }
            }
            // If it came from a file, echo it to the log, except ## comments.
            if !input.starts_with("##") {
                let _ = writeln!(market.out(), "{input}");
            }
        } else {
            if prompt {
                print_action_prompt();
                prompt = false;
            }
            print!("> ");
            let _ = io::stdout().flush();
            // The C++ loop spins forever at end of console input; stop instead.
            input = read_console_line().unwrap_or_else(|| {
                done = true;
                String::new()
            });
        }
        input.make_ascii_uppercase();
        if log_to_file && !file_active && !input.starts_with("##") {
            let _ = writeln!(market.out(), "{input}");
        }
        space_semicolon(&mut input);

        let words = split(&input, " \t\x0b\n\r");
        if let Some(command) = words.first() {
            if command == "QUIT" {
                done = true;
            } else if command.starts_with('#') {
                // Comment.
            } else if command == "F" || command == "FILE" {
                if file_active {
                    println!("Only one input file at a time can be open.");
                } else {
                    print!("Command file name: ");
                    let _ = io::stdout().flush();
                    let filename = read_console_line().unwrap_or_default();
                    match File::open(&filename) {
                        Ok(file) => {
                            command_file = Some(BufReader::new(file));
                            file_active = true;
                        }
                        Err(_) => println!("Cannot open {filename}"),
                    }
                }
            } else if command == "?" || command == "HELP" {
                Market::help(&mut io::stdout());
                print_file_help(market.out());
            } else if !market.apply(&words) {
                eprintln!("Cannot process command {}", words.join(" "));
            }
        }
        let _ = market.out().flush();
    }
    ExitCode::SUCCESS
}

/// Producer to engine.
enum Request {
    /// One input line: the text to echo to the log first, then the
    /// upper-cased words.
    Line { echo: Vec<String>, words: Vec<String> },
    /// A message for the console, printed in order with the log.
    Print(String),
}

/// Engine to logger.
enum LogMessage {
    Data(Vec<u8>),
    /// Flush the sink, then acknowledge.
    Flush(Sender<()>),
}

/// The engine's log: every write goes to the logger thread, and a flush
/// returns once the logger has written and flushed everything before it.
#[derive(Clone)]
struct LogWriter(Sender<LogMessage>);

impl LogWriter {
    fn sync(&self) -> io::Result<()> {
        let (ack_tx, ack_rx) = channel();
        self.0
            .send(LogMessage::Flush(ack_tx))
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        ack_rx
            .recv()
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    }
}

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .send(LogMessage::Data(buf.to_vec()))
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sync()
    }
}

/// The producer's end of the engine channels.
struct EngineLink {
    requests: Sender<Request>,
    acks: Receiver<()>,
    pending: usize,
}

impl EngineLink {
    fn send(&mut self, request: Request) {
        if self.requests.send(request).is_ok() {
            self.pending += 1;
        }
    }

    /// Wait until the engine has finished every request sent so far.
    fn wait_idle(&mut self) {
        while self.pending > 0 && self.acks.recv().is_ok() {
            self.pending -= 1;
        }
        self.pending = 0;
    }
}

fn logger(mut sink: Box<dyn Write + Send>, messages: Receiver<LogMessage>) {
    for message in messages {
        match message {
            LogMessage::Data(bytes) => {
                let _ = sink.write_all(&bytes);
            }
            LogMessage::Flush(ack) => {
                let _ = sink.flush();
                let _ = ack.send(());
            }
        }
    }
    let _ = sink.flush();
}

fn engine(log: LogWriter, requests: Receiver<Request>, acks: Sender<()>) {
    let prompt_log = log.clone();
    set_before_prompt(move || {
        let _ = prompt_log.sync();
    });
    let mut market = Market::new(Box::new(log));
    for request in requests {
        match request {
            Request::Line { echo, words } => {
                for line in echo {
                    let _ = writeln!(market.out(), "{line}");
                }
                if let Some(command) = words.first() {
                    let handled_by_producer = command == "QUIT"
                        || command.starts_with('#')
                        || command == "F"
                        || command == "FILE";
                    if handled_by_producer {
                    } else if command == "?" || command == "HELP" {
                        let _ = market.out().flush();
                        Market::help(&mut io::stdout());
                        print_file_help(market.out());
                    } else if !market.apply(&words) {
                        let _ = market.out().flush();
                        eprintln!("Cannot process command {}", words.join(" "));
                    }
                }
            }
            Request::Print(text) => {
                let _ = market.out().flush();
                println!("{text}");
            }
        }
        let _ = market.out().flush();
        let _ = acks.send(());
    }
}

fn producer(mut link: EngineLink, interactive: bool, mut command_file: Option<BufReader<File>>, log_to_file: bool) {
    let mut done = false;
    let mut prompt = true;
    let mut file_active = command_file.is_some();
    while !done {
        let mut input;
        let mut echo = Vec::new();
        if let (true, Some(reader)) = (file_active, &mut command_file) {
            let good;
            (input, good) = read_file_line(reader);
            if !good {
                if interactive {
                    input = "# Switching to console input.".to_string();
                    file_active = false;
                } else {
                    input = "# end of command file.".to_string();
                    done = true;
                }
            }
            if !input.starts_with("##") {
                echo.push(input.clone());
            }
        } else {
            link.wait_idle();
            if prompt {
                print_action_prompt();
                prompt = false;
            }
            print!("> ");
            let _ = io::stdout().flush();
            input = read_console_line().unwrap_or_else(|| {
                done = true;
                String::new()
            });
        }
        input.make_ascii_uppercase();
        if log_to_file && !file_active && !input.starts_with("##") {
            echo.push(input.clone());
        }
        space_semicolon(&mut input);

        let words = split(&input, " \t\x0b\n\r");
        let command = words.first().cloned();
        link.send(Request::Line { echo, words });
        match command.as_deref() {
            Some("QUIT") => done = true,
            Some("F" | "FILE") => {
                if file_active {
                    link.send(Request::Print(
                        "Only one input file at a time can be open.".to_string(),
                    ));
                } else {
                    link.wait_idle();
                    print!("Command file name: ");
                    let _ = io::stdout().flush();
                    let filename = read_console_line().unwrap_or_default();
                    match File::open(&filename) {
                        Ok(file) => {
                            command_file = Some(BufReader::new(file));
                            file_active = true;
                        }
                        Err(_) => println!("Cannot open {filename}"),
                    }
                }
            }
            _ => {}
        }
    }
}

fn run_multi_threaded(setup: Setup) -> ExitCode {
    let Setup {
        interactive,
        command_file,
        log,
        log_to_file,
    } = setup;
    let (log_tx, log_rx) = channel();
    let (request_tx, request_rx) = channel();
    let (ack_tx, ack_rx) = channel();

    let logger = thread::spawn(move || logger(log, log_rx));
    let engine = thread::spawn(move || engine(LogWriter(log_tx), request_rx, ack_tx));
    let link = EngineLink {
        requests: request_tx,
        acks: ack_rx,
        pending: 0,
    };
    let producer = thread::spawn(move || producer(link, interactive, command_file, log_to_file));

    let mut ok = producer.join().is_ok();
    ok &= engine.join().is_ok();
    ok &= logger.join().is_ok();
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
