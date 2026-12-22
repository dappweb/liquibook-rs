//! Command parsing helpers, ported from `Util.h` / `Util.cpp`.
//!
//! The numeric conversions reproduce the C `strtoul` / `strtol` behaviour the
//! C++ code relies on, including truncation to 32 bits, so that malformed or
//! out-of-range input is treated exactly as the C++ program treats it.

use std::cell::RefCell;
use std::io::{self, BufRead, Write};

use liquibook::Price;

pub const INVALID_UINT32: u32 = u32::MAX;
pub const INVALID_INT32: i32 = i32::MAX;

/// `isspace` in the C locale.
fn is_c_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// Break `input` on any of the `delimiters`. Like the C++ template, adjacent
/// delimiters produce empty tokens, but a trailing delimiter does not.
pub fn split(input: &str, delimiters: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut pos = 0;
    let end = input.len();
    while pos < end {
        let last = input[pos..]
            .find(|c| delimiters.contains(c))
            .map_or(end, |i| pos + i);
        tokens.push(input[pos..last].to_string());
        pos = last + 1;
    }
    tokens
}

/// The token at `pos`, advancing `pos`, or an empty string past the end.
pub fn next_token(tokens: &[String], pos: &mut usize) -> String {
    match tokens.get(*pos) {
        Some(token) => {
            *pos += 1;
            token.clone()
        }
        None => String::new(),
    }
}

/// Parse like `strtoul`/`strtol` in base 10. Returns the sign, the magnitude
/// (saturated to `u64::MAX`, `None` on overflow) and whether the whole string
/// was consumed (`*end == '\0'`).
fn c_parse(input: &str) -> (bool, Option<u64>, bool) {
    let rest = input.trim_start_matches(is_c_space);
    let (negative, digits) = match rest.as_bytes().first() {
        Some(b'-') => (true, &rest[1..]),
        Some(b'+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
    if count == 0 {
        // No conversion: `end` points at the start of the input.
        return (false, Some(0), input.is_empty());
    }
    let magnitude = digits[..count].bytes().try_fold(0u64, |acc, d| {
        acc.checked_mul(10)?.checked_add(u64::from(d - b'0'))
    });
    (negative, magnitude, count == digits.len())
}

/// Convert a string to u32, or `INVALID_UINT32` if it is ill-formed.
pub fn to_uint32(input: &str) -> u32 {
    let (negative, magnitude, complete) = c_parse(input);
    if !complete {
        return INVALID_UINT32;
    }
    let value = match magnitude {
        None => u64::MAX,
        Some(m) if negative => m.wrapping_neg(),
        Some(m) => m,
    };
    value as u32
}

/// Convert a string to i32, or `INVALID_INT32` if it is ill-formed.
/// The C++ version returns `uint32_t`; every caller stores it in an `int32_t`.
pub fn to_int32(input: &str) -> i32 {
    let (negative, magnitude, complete) = c_parse(input);
    if !complete {
        return INVALID_INT32;
    }
    let value: i64 = match (magnitude, negative) {
        (Some(m), false) if m <= i64::MAX as u64 => m as i64,
        (Some(m), true) if m <= 1 << 63 => (m as i64).wrapping_neg(),
        (_, false) => i64::MAX,
        (_, true) => i64::MIN,
    };
    value as u32 as i32
}

/// Convert a string to a price: MARKET or MKT is 0, otherwise a number.
pub fn string_to_price(input: &str) -> Price {
    if input == "MARKET" || input == "MKT" {
        0
    } else {
        Price::from(to_uint32(input))
    }
}

/// A line from the console without its newline; empty at end of input.
pub fn read_console_line() -> Option<String> {
    let mut line = String::new();
    match io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            if line.ends_with('\n') {
                line.pop();
            }
            Some(line)
        }
    }
}

thread_local! {
    static BEFORE_PROMPT: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Run `hook` on this thread before each console prompt, so that output
/// still in flight elsewhere lands ahead of the prompt.
pub fn set_before_prompt(hook: impl Fn() + 'static) {
    BEFORE_PROMPT.with(|cell| *cell.borrow_mut() = Some(Box::new(hook)));
}

fn prompt_and_read(prompt: &str) -> String {
    BEFORE_PROMPT.with(|cell| {
        if let Some(hook) = &*cell.borrow() {
            hook();
        }
    });
    print!("\n{prompt}: ");
    let _ = io::stdout().flush();
    read_console_line().unwrap_or_default()
}

/// Display a prompt and ask the console user for a string.
pub fn prompt_for_string(prompt: &str, uppercase: bool) -> String {
    let input = prompt_and_read(prompt);
    if uppercase {
        input.to_ascii_uppercase()
    } else {
        input
    }
}

/// Display a prompt and ask the console user for a price.
pub fn prompt_for_price(prompt: &str) -> Price {
    string_to_price(&prompt_for_string(prompt, true))
}

/// Display a prompt and ask the console user for a u32.
pub fn prompt_for_uint32(prompt: &str) -> u32 {
    to_uint32(&prompt_and_read(prompt))
}

/// Display a prompt and ask the console user for an i32.
pub fn prompt_for_int32(prompt: &str) -> i32 {
    to_int32(&prompt_and_read(prompt))
}

/// Remove C-locale whitespace from both ends.
pub fn trim(s: &str) -> String {
    s.trim_matches(is_c_space).to_string()
}
