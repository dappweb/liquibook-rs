//! Depth feed subscriber, a port of the C++ `depth_feed_subscriber` from
//! `examples/depth_feed_publisher`.
//!
//! Connects to `depth_feed_publisher`, decodes its FAST messages and prints
//! each trade and the depth of each symbol as it changes. Reconnects if the
//! connection fails or a message is out of sequence.
//!
//! Usage: depth_feed_subscriber [-h <host>] [-p <port>] [-t <template file>]
//!
//! The defaults are 127.0.0.1, port 10003 and `./templates/depth.xml` (a
//! built-in copy is used if it is not found).

// The modules live with the publisher, which uses the parts this binary
// does not.
#[path = "depth_feed_publisher/depth_feed_connection.rs"]
#[allow(dead_code)]
mod depth_feed_connection;
#[path = "depth_feed_publisher/depth_feed_subscriber.rs"]
mod depth_feed_subscriber;
#[path = "depth_feed_publisher/fast.rs"]
#[allow(dead_code)]
mod fast;
#[path = "depth_feed_publisher/order.rs"]
#[allow(dead_code)]
mod order;
#[path = "depth_feed_publisher/template_consumer.rs"]
mod template_consumer;
#[path = "depth_feed_publisher/xml.rs"]
mod xml;

use std::env;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use depth_feed_connection::DepthFeedConnection;
use depth_feed_subscriber::DepthFeedSubscriber;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();

    // Create the connection
    let connection = match DepthFeedConnection::new(&args) {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("Exception caught at main level: {error}");
            return ExitCode::from(255);
        }
    };

    // Create feed subscriber
    let feed = Arc::new(Mutex::new(DepthFeedSubscriber::new(Arc::clone(
        connection.get_templates(),
    ))));

    // Set up handlers
    let msg_feed = Arc::clone(&feed);
    connection.set_message_handler(Box::new(move |data| {
        msg_feed.lock().unwrap().handle_message(data)
    }));
    connection.set_reset_handler(Box::new(move || feed.lock().unwrap().handle_reset()));

    // Connect to server
    connection.connect();
    connection.run();
    ExitCode::SUCCESS
}
