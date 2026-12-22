//! TCP transport shared by the publisher and the subscriber, replacing the
//! C++ ASIO code with blocking `std::net` sockets and a thread.
//!
//! The publisher accepts subscribers on a background thread and sends to
//! every session from the order-generating thread. The subscriber connects,
//! reads in a loop, and reconnects after an error.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::fast::{Encoder, FieldSet, TemplateRegistry, Value};
use crate::template_consumer::{self, DEFAULT_TEMPLATE_FILE, ID_SEQ_NUM};

/// Handles received bytes; returns false to drop the connection.
pub type MessageHandler = Box<dyn FnMut(&[u8]) -> bool + Send>;
/// Called after each (re)connection to the publisher.
pub type ResetHandler = Box<dyn FnMut() + Send>;

const TID_TRADE_MESSAGE: u32 = 1;
const TID_DEPTH_MESSAGE: u32 = 2;

const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 10003;
const RECV_BUFFER_SIZE: usize = 128;

/// Session between a publisher and one subscriber.
pub struct DepthFeedSession {
    connected: bool,
    seq_num: u32,
    socket: TcpStream,
    encoder: Encoder,
    sent_symbols: BTreeSet<String>,
}

impl DepthFeedSession {
    fn new(socket: TcpStream, templates: Arc<TemplateRegistry>) -> Self {
        Self {
            connected: false,
            seq_num: 0,
            socket,
            encoder: Encoder::new(templates),
            sent_symbols: BTreeSet::new(),
        }
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn set_connected(&mut self) {
        self.connected = true;
    }

    /// Send a trade message.
    pub fn send_trade(&mut self, message: &mut FieldSet) {
        self.set_sequence_num(message);
        println!("sending trade message with {} fields", message.size());
        self.send(TID_TRADE_MESSAGE, message);
    }

    /// Send an incremental update if this client already has this symbol.
    /// Returns whether it was sent.
    pub fn send_incr_update(&mut self, symbol: &str, message: &mut FieldSet) -> bool {
        if !self.sent_symbols.contains(symbol) {
            return false;
        }
        self.set_sequence_num(message);
        self.send(TID_DEPTH_MESSAGE, message);
        true
    }

    /// Send a full update if the client has not yet received this symbol.
    pub fn send_full_update(&mut self, symbol: &str, message: &mut FieldSet) {
        if self.sent_symbols.insert(symbol.to_string()) {
            self.set_sequence_num(message);
            self.send(TID_DEPTH_MESSAGE, message);
        }
    }

    fn set_sequence_num(&mut self, message: &mut FieldSet) {
        self.seq_num = self.seq_num.wrapping_add(1);
        let value = Value::UInt(self.seq_num.into());
        if !message.replace_field(ID_SEQ_NUM, value.clone()) {
            message.add_field(ID_SEQ_NUM, value);
        }
    }

    fn send(&mut self, template_id: u32, message: &FieldSet) {
        let result = self
            .encoder
            .encode_message(template_id, message)
            .and_then(|bytes| self.socket.write_all(&bytes).map_err(|e| e.to_string()));
        if let Err(error) = result {
            println!("Error {error} sending message");
            self.connected = false;
        }
    }
}

/// The publisher's acceptor and sessions, or the subscriber's connection.
pub struct DepthFeedConnection {
    host: String,
    port: u16,
    templates: Arc<TemplateRegistry>,
    msg_handler: Mutex<Option<MessageHandler>>,
    reset_handler: Mutex<Option<ResetHandler>>,
    sessions: Mutex<Vec<DepthFeedSession>>,
    acceptor: Mutex<Option<TcpListener>>,
    socket: Mutex<Option<TcpStream>>,
}

impl DepthFeedConnection {
    /// Read `-t <template file>`, `-h <host>` and `-p <port>` from the
    /// command line and load the templates.
    pub fn new(args: &[String]) -> Result<Self, String> {
        let template_filename = template_file_from_args(args);
        let port = port_from_args(args)?;
        Ok(Self {
            host: host_from_args(args).to_string(),
            port,
            templates: Arc::new(template_consumer::parse_templates(template_filename)?),
            msg_handler: Mutex::new(None),
            reset_handler: Mutex::new(None),
            sessions: Mutex::new(Vec::new()),
            acceptor: Mutex::new(None),
            socket: Mutex::new(None),
        })
    }

    pub fn get_templates(&self) -> &Arc<TemplateRegistry> {
        &self.templates
    }

    /// Connect to the publisher, retrying every 3 seconds.
    pub fn connect(&self) {
        println!("Connecting to feed");
        loop {
            match TcpStream::connect((self.host.as_str(), self.port)) {
                Ok(socket) => {
                    println!("connected to feed");
                    *self.socket.lock().unwrap() = Some(socket);
                    if let Some(reset) = self.reset_handler.lock().unwrap().as_mut() {
                        reset();
                    }
                    return;
                }
                Err(error) => {
                    println!("on_connect, error={error}");
                    thread::sleep(Duration::from_secs(3));
                }
            }
        }
    }

    /// Start listening for subscribers on all interfaces.
    pub fn accept(&self) -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, self.port))?;
        *self.acceptor.lock().unwrap() = Some(listener);
        Ok(())
    }

    /// Accept subscribers if `accept` was called, otherwise receive from the
    /// publisher. Does not return.
    pub fn run(&self) {
        println!("DepthFeedConnection::run()");
        let acceptor = self.acceptor.lock().unwrap().take();
        match acceptor {
            Some(listener) => loop {
                self.on_accept(listener.accept().map(|(socket, _)| socket));
            },
            None => self.receive_loop(),
        }
    }

    pub fn set_message_handler(&self, handler: MessageHandler) {
        *self.msg_handler.lock().unwrap() = Some(handler);
    }

    pub fn set_reset_handler(&self, handler: ResetHandler) {
        *self.reset_handler.lock().unwrap() = Some(handler);
    }

    /// Send a trade message to all clients.
    pub fn send_trade(&self, message: &mut FieldSet) {
        let mut sessions = self.connected_sessions();
        for session in sessions.iter_mut() {
            session.send_trade(message);
        }
    }

    /// Send an incremental update. Returns true if every session could
    /// handle an incremental update.
    pub fn send_incr_update(&self, symbol: &str, message: &mut FieldSet) -> bool {
        let mut none_new = true;
        let mut sessions = self.connected_sessions();
        for session in sessions.iter_mut() {
            if !session.send_incr_update(symbol, message) {
                none_new = false;
            }
        }
        none_new
    }

    /// Send a full update to the sessions that have not yet had this symbol.
    pub fn send_full_update(&self, symbol: &str, message: &mut FieldSet) {
        let mut sessions = self.connected_sessions();
        for session in sessions.iter_mut() {
            session.send_full_update(symbol, message);
        }
    }

    /// Lock the sessions, dropping those that are no longer connected.
    fn connected_sessions(&self) -> std::sync::MutexGuard<'_, Vec<DepthFeedSession>> {
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(DepthFeedSession::connected);
        sessions
    }

    fn on_accept(&self, result: io::Result<TcpStream>) {
        match result {
            Ok(socket) => {
                println!("accepted client connection");
                // Small writes go out at once, so a subscriber that reads one
                // message per receive (as the C++ one does) sees them apart.
                let _ = socket.set_nodelay(true);
                let mut session = DepthFeedSession::new(socket, Arc::clone(&self.templates));
                session.set_connected();
                self.sessions.lock().unwrap().push(session);
            }
            Err(error) => {
                println!("on_accept, error={error}");
                thread::sleep(Duration::from_secs(2));
            }
        }
    }

    fn receive_loop(&self) {
        let mut buffer = [0u8; RECV_BUFFER_SIZE];
        loop {
            let socket = self.socket.lock().unwrap().take();
            let Some(mut socket) = socket else {
                return;
            };
            loop {
                match socket.read(&mut buffer) {
                    Ok(0) => {
                        println!("Error end of file receiving message");
                        break;
                    }
                    Ok(n) => {
                        if !self.on_receive(&buffer[..n]) {
                            break;
                        }
                    }
                    Err(error) => {
                        println!("Error {error} receiving message");
                        break;
                    }
                }
            }
            drop(socket);
            thread::sleep(Duration::from_secs(3));
            self.connect();
        }
    }

    fn on_receive(&self, data: &[u8]) -> bool {
        match self.msg_handler.lock().unwrap().as_mut() {
            Some(handler) => handler(data),
            None => true,
        }
    }
}

fn arg_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).map(String::as_str)
}

pub fn template_file_from_args(args: &[String]) -> &str {
    arg_after(args, "-t").unwrap_or(DEFAULT_TEMPLATE_FILE)
}

pub fn host_from_args(args: &[String]) -> &str {
    arg_after(args, "-h").unwrap_or(DEFAULT_HOST)
}

pub fn port_from_args(args: &[String]) -> Result<u16, String> {
    match arg_after(args, "-p") {
        Some(port) => port.parse().map_err(|e| format!("bad port {port:?}: {e}")),
        None => Ok(DEFAULT_PORT),
    }
}
