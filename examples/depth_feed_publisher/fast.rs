//! A small FAST 1.1 (FIX Adapted for STreaming) codec, standing in for the
//! QuickFAST library used by the C++ example.
//!
//! Messages are described by XML templates such as `templates/depth.xml`.
//! Supported: `uInt8/16/32/64` and `int8/16/32/64` integers, ASCII `string`,
//! `decimal` (with one operator or with separate `<exponent>` and
//! `<mantissa>` operators), `sequence` (with an optional `<length>`),
//! `group`, mandatory and optional presence, and the `constant`, `default`,
//! `copy`, `increment` and `delta` operators.
//!
//! Operator state lives in dictionaries keyed by field name (or `key`). The
//! `dictionary` attribute of a template, sequence, group or operator selects
//! the `global` (default), `template`, `type` or a user-defined dictionary,
//! as in the FAST specification and QuickFAST. A template with `reset="Y"`
//! clears every dictionary before each of its messages.
//!
//! A message is encoded the way QuickFAST encodes one: the presence map, the
//! template ID (omitted when it repeats the previous one), then the fields.
//! There is no length prefix or other framing.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::xml::{self, Element};

/// A field value in a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    UInt(u64),
    Int(i64),
    Ascii(String),
    /// `mantissa * 10^exponent`, with the exponent in -63..=63.
    Decimal {
        exponent: i32,
        mantissa: i64,
    },
    Sequence(Vec<FieldSet>),
    Group(FieldSet),
}

/// The fields of a message, of one sequence entry or of a group, looked up
/// by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldSet {
    fields: Vec<(String, Value)>,
}

impl FieldSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn size(&self) -> usize {
        self.fields.len()
    }

    pub fn add_field(&mut self, name: &str, value: Value) {
        self.fields.push((name.to_string(), value));
    }

    /// Replace the value of an existing field. Returns false if there is none.
    pub fn replace_field(&mut self, name: &str, value: Value) -> bool {
        match self.fields.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => {
                *v = value;
                true
            }
            None => false,
        }
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    pub fn get_uint(&self, name: &str) -> Option<u64> {
        match self.get(name)? {
            Value::UInt(n) => Some(*n),
            _ => None,
        }
    }

    pub fn get_int(&self, name: &str) -> Option<i64> {
        match self.get(name)? {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn get_ascii(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Value::Ascii(s) => Some(s),
            _ => None,
        }
    }

    /// A decimal field as `(exponent, mantissa)`.
    pub fn get_decimal(&self, name: &str) -> Option<(i32, i64)> {
        match self.get(name)? {
            Value::Decimal { exponent, mantissa } => Some((*exponent, *mantissa)),
            _ => None,
        }
    }

    pub fn get_sequence(&self, name: &str) -> Option<&[FieldSet]> {
        match self.get(name)? {
            Value::Sequence(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn get_group(&self, name: &str) -> Option<&FieldSet> {
        match self.get(name)? {
            Value::Group(fields) => Some(fields),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    UInt,
    Int,
    Ascii,
    Decimal,
}

impl Kind {
    /// The base value of a delta when the dictionary has no previous value
    /// and the operator no initial value.
    fn zero(self) -> Value {
        match self {
            Kind::UInt => Value::UInt(0),
            Kind::Int => Value::Int(0),
            Kind::Ascii => Value::Ascii(String::new()),
            Kind::Decimal => Value::Decimal {
                exponent: 0,
                mantissa: 0,
            },
        }
    }
}

/// Field operator, with its initial value where the operator takes one.
#[derive(Clone, Debug)]
enum Op {
    None,
    Constant(Value),
    Default(Option<Value>),
    Copy(Option<Value>),
    Increment(Option<Value>),
    Delta(Option<Value>),
}

#[derive(Clone, Debug)]
struct Scalar {
    name: String,
    kind: Kind,
    optional: bool,
    op: Op,
    /// Dictionary key, qualified by the dictionary it lives in.
    key: String,
}

impl Scalar {
    fn uses_pmap(&self) -> bool {
        match self.op {
            Op::None | Op::Delta(_) => false,
            Op::Constant(_) => self.optional,
            _ => true,
        }
    }
}

#[derive(Clone, Debug)]
enum Instruction {
    Scalar(Scalar),
    /// A decimal with separate exponent and mantissa operators. The exponent
    /// carries the presence of the decimal; the mantissa is mandatory and is
    /// only in the stream when the exponent is present.
    Decimal {
        name: String,
        exponent: Scalar,
        mantissa: Scalar,
    },
    Sequence {
        name: String,
        length: Scalar,
        body: Vec<Instruction>,
    },
    Group {
        name: String,
        optional: bool,
        body: Vec<Instruction>,
    },
}

impl Instruction {
    /// Whether this instruction takes a bit in the enclosing presence map.
    fn uses_pmap(&self) -> bool {
        match self {
            Instruction::Scalar(s) => s.uses_pmap(),
            Instruction::Decimal {
                exponent, mantissa, ..
            } => exponent.uses_pmap() || mantissa.uses_pmap(),
            Instruction::Sequence { length, .. } => length.uses_pmap(),
            Instruction::Group { optional, .. } => *optional,
        }
    }
}

struct Template {
    name: String,
    reset: bool,
    body: Vec<Instruction>,
}

/// The templates of one template file, by template ID.
pub struct TemplateRegistry {
    templates: BTreeMap<u32, Template>,
}

impl TemplateRegistry {
    /// Parse a FAST template XML document.
    pub fn parse(text: &str) -> Result<Self, String> {
        let root = xml::parse(text)?;
        if root.local_name() != "templates" {
            return Err(format!("root element is <{}>, not <templates>", root.name));
        }
        let root_dictionary = root.attr("dictionary").unwrap_or("global");
        let mut templates = BTreeMap::new();
        for element in root.children.iter().filter(|e| e.local_name() == "template") {
            let id_text = element.attr("id").ok_or("template without an id")?;
            let id = id_text
                .parse::<u32>()
                .map_err(|e| format!("bad template id: {e}"))?;
            let name = element.attr("name").unwrap_or(id_text).to_string();
            let reset = matches!(element.attr("reset"), Some("Y" | "yes" | "true"));
            let type_name = element
                .children
                .iter()
                .find(|c| c.local_name() == "typeRef")
                .and_then(|c| c.attr("name"))
                .unwrap_or(&name);
            let ctx = Ctx {
                dictionary: element.attr("dictionary").unwrap_or(root_dictionary),
                template: id_text,
                type_name,
            };
            let body = parse_instructions(&element.children, &ctx)
                .map_err(|e| format!("template {name}: {e}"))?;
            if templates.insert(id, Template { name, reset, body }).is_some() {
                return Err(format!("duplicate template id {id}"));
            }
        }
        Ok(Self { templates })
    }

    /// The template IDs and names, in ID order.
    pub fn template_names(&self) -> Vec<(u32, &str)> {
        self.templates
            .iter()
            .map(|(id, t)| (*id, t.name.as_str()))
            .collect()
    }

    fn get(&self, id: u32) -> Result<&Template, String> {
        self.templates
            .get(&id)
            .ok_or_else(|| format!("unknown template id {id}"))
    }
}

/// Where the instructions being parsed keep their dictionary entries.
struct Ctx<'a> {
    dictionary: &'a str,
    template: &'a str,
    type_name: &'a str,
}

impl<'a> Ctx<'a> {
    /// The context for the children of `e`, which may name a dictionary.
    fn enter(&self, e: &'a Element) -> Ctx<'a> {
        Ctx {
            dictionary: e.attr("dictionary").unwrap_or(self.dictionary),
            ..*self
        }
    }

    fn key(&self, key: &str, dictionary: Option<&str>) -> String {
        match dictionary.unwrap_or(self.dictionary) {
            "global" => key.to_string(),
            "template" => format!("template {}\0{key}", self.template),
            "type" => format!("type {}\0{key}", self.type_name),
            other => format!("dictionary {other}\0{key}"),
        }
    }
}

fn parse_instructions(elements: &[Element], ctx: &Ctx) -> Result<Vec<Instruction>, String> {
    let mut body = Vec::new();
    for e in elements {
        let optional = e.attr("presence") == Some("optional");
        let kind = match e.local_name() {
            "typeRef" | "length" => continue,
            "uInt8" | "uInt16" | "uInt32" | "uInt64" => Kind::UInt,
            "int8" | "int16" | "int32" | "int64" => Kind::Int,
            "string" if e.attr("charset").unwrap_or("ascii") == "ascii" => Kind::Ascii,
            "decimal" => {
                let split = e
                    .children
                    .iter()
                    .any(|c| matches!(c.local_name(), "exponent" | "mantissa"));
                if !split {
                    Kind::Decimal
                } else {
                    body.push(parse_split_decimal(e, optional, ctx)?);
                    continue;
                }
            }
            "sequence" => {
                let name = e.attr("name").ok_or("sequence without a name")?.to_string();
                let ctx = ctx.enter(e);
                let default_length = format!("{name}Length");
                let length = match e.children.iter().find(|c| c.local_name() == "length") {
                    Some(len) => parse_scalar(len, Kind::UInt, &default_length, optional, &ctx)?,
                    None => Scalar {
                        name: default_length.clone(),
                        kind: Kind::UInt,
                        optional,
                        op: Op::None,
                        key: ctx.key(&default_length, None),
                    },
                };
                let body_elements = parse_instructions(&e.children, &ctx)?;
                body.push(Instruction::Sequence {
                    name,
                    length,
                    body: body_elements,
                });
                continue;
            }
            "group" => {
                let name = e.attr("name").ok_or("group without a name")?.to_string();
                let group_body = parse_instructions(&e.children, &ctx.enter(e))?;
                body.push(Instruction::Group {
                    name,
                    optional,
                    body: group_body,
                });
                continue;
            }
            other => return Err(format!("unsupported FAST instruction <{other}>")),
        };
        body.push(Instruction::Scalar(parse_scalar(e, kind, "", optional, ctx)?));
    }
    Ok(body)
}

fn parse_split_decimal(e: &Element, optional: bool, ctx: &Ctx) -> Result<Instruction, String> {
    let name = e.attr("name").ok_or("decimal without a name")?.to_string();
    let part = |part: &str, optional: bool| -> Result<Scalar, String> {
        let default_name = format!("{name}.{part}");
        match e.children.iter().find(|c| c.local_name() == part) {
            Some(element) => parse_scalar(element, Kind::Int, &default_name, optional, ctx),
            None => Ok(Scalar {
                key: ctx.key(&default_name, None),
                name: default_name,
                kind: Kind::Int,
                optional,
                op: Op::None,
            }),
        }
    };
    let exponent = part("exponent", optional)?;
    let mantissa = part("mantissa", false)?;
    if let Some(Value::Int(n)) = op_initial(&exponent.op) {
        exponent_of(*n).map_err(|e| format!("{name}: {e}"))?;
    }
    if let Op::Increment(_) = exponent.op {
        return Err(format!("{name}: increment is not allowed on a decimal exponent"));
    }
    Ok(Instruction::Decimal {
        name,
        exponent,
        mantissa,
    })
}

fn op_initial(op: &Op) -> Option<&Value> {
    match op {
        Op::None => None,
        Op::Constant(v) => Some(v),
        Op::Default(v) | Op::Copy(v) | Op::Increment(v) | Op::Delta(v) => v.as_ref(),
    }
}

fn parse_scalar(
    e: &Element,
    kind: Kind,
    default_name: &str,
    optional: bool,
    ctx: &Ctx,
) -> Result<Scalar, String> {
    let name = e.attr("name").unwrap_or(default_name).to_string();
    if name.is_empty() {
        return Err(format!("<{}> without a name", e.name));
    }
    let mut op = Op::None;
    let mut key = ctx.key(&name, None);
    if let Some(op_element) = e.children.first() {
        key = ctx.key(
            op_element.attr("key").unwrap_or(&name),
            op_element.attr("dictionary"),
        );
        let initial = op_element
            .attr("value")
            .map(|v| parse_value(kind, v))
            .transpose()
            .map_err(|err| format!("{name}: {err}"))?;
        op = match op_element.local_name() {
            "constant" => Op::Constant(initial.ok_or(format!("{name}: constant without a value"))?),
            "default" => {
                if !optional && initial.is_none() {
                    return Err(format!("{name}: mandatory default without a value"));
                }
                Op::Default(initial)
            }
            "copy" => Op::Copy(initial),
            "increment" if matches!(kind, Kind::UInt | Kind::Int) => Op::Increment(initial),
            "delta" => Op::Delta(initial),
            other => return Err(format!("{name}: unsupported operator <{other}>")),
        };
    }
    Ok(Scalar {
        name,
        kind,
        optional,
        op,
        key,
    })
}

fn parse_value(kind: Kind, text: &str) -> Result<Value, String> {
    Ok(match kind {
        Kind::UInt => Value::UInt(text.parse().map_err(|e| format!("bad value {text:?}: {e}"))?),
        Kind::Int => Value::Int(text.parse().map_err(|e| format!("bad value {text:?}: {e}"))?),
        Kind::Ascii => Value::Ascii(text.to_string()),
        Kind::Decimal => parse_decimal(text)?,
    })
}

/// Parse a decimal such as `-1.25` or `3e-2`, normalized so the mantissa
/// has no trailing zeros.
fn parse_decimal(text: &str) -> Result<Value, String> {
    let bad = || format!("bad decimal {text:?}");
    let trimmed = text.trim();
    let (number, exp) = match trimmed.find(['e', 'E']) {
        Some(i) => (
            &trimmed[..i],
            trimmed[i + 1..].parse::<i64>().map_err(|_| bad())?,
        ),
        None => (trimmed, 0),
    };
    let (negative, digits) = match number.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, number.strip_prefix('+').unwrap_or(number)),
    };
    let (int_part, frac_part) = digits.split_once('.').unwrap_or((digits, ""));
    let all_digits = format!("{int_part}{frac_part}");
    if all_digits.is_empty() || !all_digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let mut mantissa: i64 = all_digits.parse().map_err(|_| bad())?;
    if negative {
        mantissa = -mantissa;
    }
    let mut exponent = exp - frac_part.len() as i64;
    if mantissa == 0 {
        exponent = 0;
    }
    while mantissa != 0 && mantissa % 10 == 0 {
        mantissa /= 10;
        exponent += 1;
    }
    Ok(Value::Decimal {
        exponent: exponent_of(exponent)?,
        mantissa,
    })
}

fn exponent_of(n: i64) -> Result<i32, String> {
    if (-63..=63).contains(&n) {
        Ok(n as i32)
    } else {
        Err(format!("decimal exponent {n} out of range"))
    }
}

/// Previous value of a dictionary entry. A missing entry is undefined.
#[derive(Clone, Debug)]
enum Prev {
    Empty,
    Assigned(Value),
}

/// Codec state shared by encoder and decoder: the dictionaries and the last
/// template ID.
#[derive(Clone, Default)]
struct State {
    dictionary: HashMap<String, Prev>,
    template_id: Option<u32>,
}

impl State {
    /// For copy and increment: the value a field takes when its presence map
    /// bit is clear. `Some(None)` means absent, `None` means not allowed.
    fn implied(&self, s: &Scalar, initial: &Option<Value>) -> Result<Option<Option<Value>>, String> {
        let increment = matches!(s.op, Op::Increment(_));
        Ok(match self.dictionary.get(&s.key) {
            Some(Prev::Assigned(prev)) if increment => Some(Some(match prev {
                Value::UInt(n) => Value::UInt(n.wrapping_add(1)),
                Value::Int(n) => Value::Int(n.wrapping_add(1)),
                _ => return Err(format!("{}: cannot increment {prev:?}", s.name)),
            })),
            Some(Prev::Assigned(prev)) => Some(Some(prev.clone())),
            Some(Prev::Empty) => s.optional.then_some(None),
            None => match initial {
                Some(v) => Some(Some(v.clone())),
                None => s.optional.then_some(None),
            },
        })
    }

    /// For delta: the value the transmitted difference applies to.
    fn delta_base(&self, s: &Scalar, initial: &Option<Value>) -> Result<Value, String> {
        match self.dictionary.get(&s.key) {
            Some(Prev::Assigned(prev)) => Ok(prev.clone()),
            Some(Prev::Empty) => Err(format!("{}: delta base value is empty", s.name)),
            None => Ok(initial.clone().unwrap_or_else(|| s.kind.zero())),
        }
    }

    fn remember(&mut self, s: &Scalar, value: Option<&Value>) {
        let prev = match value {
            Some(v) => Prev::Assigned(v.clone()),
            None => Prev::Empty,
        };
        self.dictionary.insert(s.key.clone(), prev);
    }
}

#[derive(Default)]
struct PresenceMap {
    bits: Vec<bool>,
    pos: usize,
}

impl PresenceMap {
    fn set_next(&mut self, bit: bool) {
        self.bits.push(bit);
    }

    fn next(&mut self) -> bool {
        let bit = self.bits.get(self.pos).copied().unwrap_or(false);
        self.pos += 1;
        bit
    }

    /// Seven bits per byte, trailing zero bytes dropped, stop bit on the last.
    fn encode(&self, out: &mut Vec<u8>) {
        let mut bytes: Vec<u8> = self
            .bits
            .chunks(7)
            .map(|chunk| {
                chunk
                    .iter()
                    .enumerate()
                    .fold(0u8, |acc, (i, &bit)| acc | (u8::from(bit) << (6 - i)))
            })
            .collect();
        while bytes.len() > 1 && bytes.last() == Some(&0) {
            bytes.pop();
        }
        if bytes.is_empty() {
            bytes.push(0);
        }
        *bytes.last_mut().unwrap() |= 0x80;
        out.extend_from_slice(&bytes);
    }

    fn decode(r: &mut Reader) -> Result<Self, DecodeError> {
        let mut pmap = Self::default();
        for byte in r.stop_bit_bytes()? {
            for i in (0..7).rev() {
                pmap.bits.push(byte & (1 << i) != 0);
            }
        }
        Ok(pmap)
    }
}

fn put_uint(out: &mut Vec<u8>, mut v: u64) {
    let mut groups = Vec::with_capacity(10);
    loop {
        groups.push((v & 0x7f) as u8);
        v >>= 7;
        if v == 0 {
            break;
        }
    }
    groups[0] |= 0x80;
    out.extend(groups.iter().rev());
}

fn put_int(out: &mut Vec<u8>, mut v: i64) {
    let mut groups = Vec::with_capacity(10);
    loop {
        let group = (v & 0x7f) as u8;
        groups.push(group);
        v >>= 7;
        let sign_set = group & 0x40 != 0;
        if (v == 0 && !sign_set) || (v == -1 && sign_set) {
            break;
        }
    }
    groups[0] |= 0x80;
    out.extend(groups.iter().rev());
}

/// A signed integer; when nullable, non-negative values are sent plus one so
/// that zero can stand for NULL.
fn put_nullable_int(out: &mut Vec<u8>, n: i64, nullable: bool, name: &str) -> Result<(), String> {
    let n = if nullable && n >= 0 {
        n.checked_add(1).ok_or_else(|| format!("{name}: value too large"))?
    } else {
        n
    };
    put_int(out, n);
    Ok(())
}

fn put_ascii(out: &mut Vec<u8>, s: &[u8]) {
    match s.split_last() {
        None => out.push(0x80),
        Some((last, init)) => {
            out.extend_from_slice(init);
            out.push(last | 0x80);
        }
    }
}

fn put_value(out: &mut Vec<u8>, s: &Scalar, v: &Value) -> Result<(), String> {
    match (s.kind, v) {
        (Kind::UInt, Value::UInt(n)) => {
            let n = if s.optional {
                n.checked_add(1).ok_or_else(|| format!("{}: value too large", s.name))?
            } else {
                *n
            };
            put_uint(out, n);
        }
        (Kind::Int, Value::Int(n)) => put_nullable_int(out, *n, s.optional, &s.name)?,
        (Kind::Ascii, Value::Ascii(text)) => {
            if !text.is_ascii() {
                return Err(format!("{}: not an ASCII string", s.name));
            }
            if s.optional && text.is_empty() {
                out.extend_from_slice(&[0x00, 0x80]);
            } else {
                put_ascii(out, text.as_bytes());
            }
        }
        (Kind::Decimal, Value::Decimal { exponent, mantissa }) => {
            exponent_of((*exponent).into()).map_err(|e| format!("{}: {e}", s.name))?;
            put_nullable_int(out, (*exponent).into(), s.optional, &s.name)?;
            put_int(out, *mantissa);
        }
        _ => return Err(format!("{}: value {v:?} does not match the template", s.name)),
    }
    Ok(())
}

fn put_optional_value(out: &mut Vec<u8>, s: &Scalar, v: Option<&Value>) -> Result<(), String> {
    match v {
        Some(v) => put_value(out, s, v),
        None => {
            out.push(0x80);
            Ok(())
        }
    }
}

/// The difference between `v` and `base`, for the delta operator.
fn put_delta(out: &mut Vec<u8>, s: &Scalar, base: &Value, v: &Value) -> Result<(), String> {
    let int_delta = |d: i128| {
        i64::try_from(d).map_err(|_| format!("{}: delta {d} out of range", s.name))
    };
    match (s.kind, base, v) {
        (Kind::UInt, Value::UInt(b), Value::UInt(n)) => {
            let d = int_delta(i128::from(*n) - i128::from(*b))?;
            put_nullable_int(out, d, s.optional, &s.name)
        }
        (Kind::Int, Value::Int(b), Value::Int(n)) => {
            let d = int_delta(i128::from(*n) - i128::from(*b))?;
            put_nullable_int(out, d, s.optional, &s.name)
        }
        (
            Kind::Decimal,
            Value::Decimal {
                exponent: be,
                mantissa: bm,
            },
            Value::Decimal { exponent, mantissa },
        ) => {
            exponent_of((*exponent).into()).map_err(|e| format!("{}: {e}", s.name))?;
            let de = i64::from(*exponent) - i64::from(*be);
            let dm = int_delta(i128::from(*mantissa) - i128::from(*bm))?;
            put_nullable_int(out, de, s.optional, &s.name)?;
            put_int(out, dm);
            Ok(())
        }
        (Kind::Ascii, Value::Ascii(b), Value::Ascii(text)) => {
            if !text.is_ascii() {
                return Err(format!("{}: not an ASCII string", s.name));
            }
            let (b, t) = (b.as_bytes(), text.as_bytes());
            let max = b.len().min(t.len());
            let prefix = b.iter().zip(t).take_while(|(x, y)| x == y).count();
            let suffix = (0..max)
                .take_while(|&i| b[b.len() - 1 - i] == t[t.len() - 1 - i])
                .count();
            // A negative subtraction length removes from the front, and is
            // sent minus one so that -1 means "remove nothing from the front".
            let (sub, diff) = if prefix >= suffix {
                ((b.len() - prefix) as i64, &t[prefix..])
            } else {
                (-((b.len() - suffix) as i64) - 1, &t[..t.len() - suffix])
            };
            put_nullable_int(out, sub, s.optional, &s.name)?;
            put_ascii(out, diff);
            Ok(())
        }
        _ => Err(format!("{}: value {v:?} does not match the template", s.name)),
    }
}

/// Encodes messages for one connection; the dictionary persists across them.
pub struct Encoder {
    templates: Arc<TemplateRegistry>,
    state: State,
}

impl Encoder {
    pub fn new(templates: Arc<TemplateRegistry>) -> Self {
        Self {
            templates,
            state: State::default(),
        }
    }

    pub fn encode_message(&mut self, template_id: u32, message: &FieldSet) -> Result<Vec<u8>, String> {
        let templates = Arc::clone(&self.templates);
        let template = templates.get(template_id)?;
        if template.reset {
            self.state.dictionary.clear();
        }
        let mut pmap = PresenceMap::default();
        let mut body = Vec::with_capacity(128);
        if self.state.template_id == Some(template_id) {
            pmap.set_next(false);
        } else {
            pmap.set_next(true);
            put_uint(&mut body, template_id.into());
            self.state.template_id = Some(template_id);
        }
        self.encode_instructions(&template.body, message, &mut pmap, &mut body)?;
        let mut out = Vec::with_capacity(body.len() + 2);
        pmap.encode(&mut out);
        out.extend_from_slice(&body);
        Ok(out)
    }

    fn encode_instructions(
        &mut self,
        body: &[Instruction],
        set: &FieldSet,
        pmap: &mut PresenceMap,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        for instruction in body {
            match instruction {
                Instruction::Scalar(s) => self.encode_scalar(s, set.get(&s.name), pmap, out)?,
                Instruction::Decimal {
                    name,
                    exponent,
                    mantissa,
                } => match set.get(name) {
                    Some(Value::Decimal {
                        exponent: e,
                        mantissa: m,
                    }) => {
                        exponent_of((*e).into()).map_err(|err| format!("{name}: {err}"))?;
                        self.encode_scalar(exponent, Some(&Value::Int((*e).into())), pmap, out)?;
                        self.encode_scalar(mantissa, Some(&Value::Int(*m)), pmap, out)?;
                    }
                    Some(v) => return Err(format!("{name}: {v:?} is not a decimal")),
                    None if !exponent.optional => {
                        return Err(format!("missing mandatory field {name}"))
                    }
                    None => self.encode_scalar(exponent, None, pmap, out)?,
                },
                Instruction::Sequence { name, length, body } => {
                    let entries = match set.get(name) {
                        Some(Value::Sequence(entries)) => Some(entries),
                        Some(v) => return Err(format!("{name}: {v:?} is not a sequence")),
                        None => None,
                    };
                    let len = entries.map(|e| Value::UInt(e.len() as u64));
                    self.encode_scalar(length, len.as_ref(), pmap, out)?;
                    for entry in entries.into_iter().flatten() {
                        self.encode_segment(body, entry, out)?;
                    }
                }
                Instruction::Group {
                    name,
                    optional,
                    body,
                } => {
                    let group = match set.get(name) {
                        Some(Value::Group(fields)) => Some(fields),
                        Some(v) => return Err(format!("{name}: {v:?} is not a group")),
                        None if !optional => return Err(format!("missing mandatory group {name}")),
                        None => None,
                    };
                    if *optional {
                        pmap.set_next(group.is_some());
                    }
                    if let Some(fields) = group {
                        self.encode_segment(body, fields, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// A sequence entry or group: its own presence map if any field needs
    /// one, then its fields.
    fn encode_segment(
        &mut self,
        body: &[Instruction],
        set: &FieldSet,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        let mut pmap = PresenceMap::default();
        let mut fields = Vec::new();
        self.encode_instructions(body, set, &mut pmap, &mut fields)?;
        if body.iter().any(Instruction::uses_pmap) {
            pmap.encode(out);
        }
        out.extend_from_slice(&fields);
        Ok(())
    }

    fn encode_scalar(
        &mut self,
        s: &Scalar,
        value: Option<&Value>,
        pmap: &mut PresenceMap,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        if value.is_none() && !s.optional && !matches!(s.op, Op::Constant(_)) {
            return Err(format!("missing mandatory field {}", s.name));
        }
        match &s.op {
            Op::None => put_optional_value(out, s, value)?,
            Op::Constant(c) => {
                if let Some(v) = value.filter(|v| *v != c) {
                    return Err(format!("{}: {v:?} differs from the constant {c:?}", s.name));
                }
                if s.optional {
                    pmap.set_next(value.is_some());
                }
            }
            Op::Default(default) => {
                if value == default.as_ref() {
                    pmap.set_next(false);
                } else {
                    pmap.set_next(true);
                    put_optional_value(out, s, value)?;
                }
            }
            Op::Copy(initial) | Op::Increment(initial) => {
                let implied = self.state.implied(s, initial)?;
                if implied.as_ref().map(Option::as_ref) == Some(value) {
                    pmap.set_next(false);
                } else {
                    pmap.set_next(true);
                    put_optional_value(out, s, value)?;
                }
                self.state.remember(s, value);
            }
            Op::Delta(initial) => match value {
                Some(v) => {
                    let base = self.state.delta_base(s, initial)?;
                    put_delta(out, s, &base, v)?;
                    self.state.remember(s, Some(v));
                }
                None => out.push(0x80),
            },
        }
        Ok(())
    }
}

#[derive(Debug)]
enum DecodeError {
    /// The data ends inside the message.
    Incomplete,
    Malformed(String),
}

impl From<String> for DecodeError {
    fn from(message: String) -> Self {
        DecodeError::Malformed(message)
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, DecodeError> {
        let b = *self.buf.get(self.pos).ok_or(DecodeError::Incomplete)?;
        self.pos += 1;
        Ok(b)
    }

    /// Bytes up to and including the one with the stop bit, stop bit cleared.
    fn stop_bit_bytes(&mut self) -> Result<Vec<u8>, DecodeError> {
        let mut bytes = Vec::new();
        loop {
            let b = self.byte()?;
            bytes.push(b & 0x7f);
            if b & 0x80 != 0 {
                return Ok(bytes);
            }
        }
    }

    fn uint(&mut self) -> Result<u64, DecodeError> {
        let mut v: u64 = 0;
        for _ in 0..10 {
            let b = self.byte()?;
            if v > u64::MAX >> 7 {
                return Err(DecodeError::Malformed("integer overflow".into()));
            }
            v = (v << 7) | u64::from(b & 0x7f);
            if b & 0x80 != 0 {
                return Ok(v);
            }
        }
        Err(DecodeError::Malformed("integer too long".into()))
    }

    fn int(&mut self) -> Result<i64, DecodeError> {
        let first = self.byte()?;
        let mut v: i64 = if first & 0x40 != 0 { -1 } else { 0 };
        v = (v << 7) | i64::from(first & 0x7f);
        if first & 0x80 != 0 {
            return Ok(v);
        }
        for _ in 1..10 {
            let b = self.byte()?;
            v = (v << 7) | i64::from(b & 0x7f);
            if b & 0x80 != 0 {
                return Ok(v);
            }
        }
        Err(DecodeError::Malformed("integer too long".into()))
    }

    /// A signed integer, `None` for NULL when nullable.
    fn nullable_int(&mut self, nullable: bool) -> Result<Option<i64>, DecodeError> {
        let n = self.int()?;
        Ok(match (nullable, n) {
            (false, n) => Some(n),
            (true, 0) => None,
            (true, n) if n > 0 => Some(n - 1),
            (true, n) => Some(n),
        })
    }

    /// An ASCII string, `None` for NULL when nullable.
    fn ascii(&mut self, nullable: bool) -> Result<Option<String>, DecodeError> {
        let bytes = self.stop_bit_bytes()?;
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Ok(match (nullable, bytes.as_slice()) {
            (false, [0]) => Some(String::new()),
            (true, [0]) => None,
            (true, [0, 0]) => Some(String::new()),
            (_, b) => Some(text(b)),
        })
    }
}

fn get_value(r: &mut Reader, s: &Scalar) -> Result<Option<Value>, DecodeError> {
    Ok(match s.kind {
        Kind::UInt => {
            let n = r.uint()?;
            match (s.optional, n) {
                (false, n) => Some(Value::UInt(n)),
                (true, 0) => None,
                (true, n) => Some(Value::UInt(n - 1)),
            }
        }
        Kind::Int => r.nullable_int(s.optional)?.map(Value::Int),
        Kind::Ascii => r.ascii(s.optional)?.map(Value::Ascii),
        Kind::Decimal => match r.nullable_int(s.optional)? {
            Some(e) => {
                let exponent = exponent_of(e).map_err(|err| format!("{}: {err}", s.name))?;
                Some(Value::Decimal {
                    exponent,
                    mantissa: r.int()?,
                })
            }
            None => None,
        },
    })
}

/// Read a delta and apply it to `base`. The base is only needed, and its
/// error only reported, when the delta is not NULL.
fn get_delta(
    r: &mut Reader,
    s: &Scalar,
    base: Result<Value, String>,
) -> Result<Option<Value>, DecodeError> {
    let Some(d) = r.nullable_int(s.optional)? else {
        return Ok(None);
    };
    let out_of_range = || DecodeError::Malformed(format!("{}: delta result out of range", s.name));
    let value = match (s.kind, base?) {
        (Kind::UInt, Value::UInt(b)) => {
            let n = i128::from(b) + i128::from(d);
            Value::UInt(u64::try_from(n).map_err(|_| out_of_range())?)
        }
        (Kind::Int, Value::Int(b)) => {
            let n = i128::from(b) + i128::from(d);
            Value::Int(i64::try_from(n).map_err(|_| out_of_range())?)
        }
        (Kind::Decimal, Value::Decimal { exponent, mantissa }) => {
            let e = exponent_of(i64::from(exponent) + d).map_err(|err| format!("{}: {err}", s.name))?;
            let dm = r.int()?;
            Value::Decimal {
                exponent: e,
                mantissa: mantissa.checked_add(dm).ok_or_else(out_of_range)?,
            }
        }
        (Kind::Ascii, Value::Ascii(b)) => {
            let diff = r.ascii(false)?.unwrap_or_default();
            let (remove, front) = if d >= 0 { (d, false) } else { (-(d + 1), true) };
            let remove = usize::try_from(remove)
                .ok()
                .filter(|&n| n <= b.len())
                .ok_or_else(|| format!("{}: subtraction length {d} too large", s.name))?;
            Value::Ascii(if front {
                diff + &b[remove..]
            } else {
                b[..b.len() - remove].to_string() + &diff
            })
        }
        (_, base) => {
            return Err(DecodeError::Malformed(format!(
                "{}: delta base {base:?} does not match the template",
                s.name
            )))
        }
    };
    Ok(Some(value))
}

/// Decodes messages from one connection; the dictionary persists across them.
pub struct Decoder {
    templates: Arc<TemplateRegistry>,
    state: State,
}

impl Decoder {
    pub fn new(templates: Arc<TemplateRegistry>) -> Self {
        Self {
            templates,
            state: State::default(),
        }
    }

    /// Forget the dictionary and template ID, as for a new connection.
    pub fn reset(&mut self) {
        self.state = State::default();
    }

    /// Decode the message at the front of `data`. Returns the template ID,
    /// the fields and the number of bytes used, or `None` if `data` holds
    /// only part of a message, in which case the decoder is unchanged.
    pub fn decode_message(&mut self, data: &[u8]) -> Result<Option<(u32, FieldSet, usize)>, String> {
        let mut state = self.state.clone();
        let mut r = Reader { buf: data, pos: 0 };
        match decode(&self.templates, &mut state, &mut r) {
            Ok((id, set)) => {
                self.state = state;
                Ok(Some((id, set, r.pos)))
            }
            Err(DecodeError::Incomplete) => Ok(None),
            Err(DecodeError::Malformed(message)) => Err(message),
        }
    }
}

fn decode(
    templates: &TemplateRegistry,
    state: &mut State,
    r: &mut Reader,
) -> Result<(u32, FieldSet), DecodeError> {
    let mut pmap = PresenceMap::decode(r)?;
    let id = if pmap.next() {
        u32::try_from(r.uint()?).map_err(|_| "template id out of range".to_string())?
    } else {
        state.template_id.ok_or("no template id".to_string())?
    };
    let template = templates.get(id)?;
    state.template_id = Some(id);
    if template.reset {
        state.dictionary.clear();
    }
    let mut set = FieldSet::new();
    decode_instructions(&template.body, state, &mut pmap, r, &mut set)?;
    Ok((id, set))
}

fn decode_instructions(
    body: &[Instruction],
    state: &mut State,
    pmap: &mut PresenceMap,
    r: &mut Reader,
    set: &mut FieldSet,
) -> Result<(), DecodeError> {
    for instruction in body {
        match instruction {
            Instruction::Scalar(s) => {
                if let Some(v) = decode_scalar(s, state, pmap, r)? {
                    set.add_field(&s.name, v);
                }
            }
            Instruction::Decimal {
                name,
                exponent,
                mantissa,
            } => {
                let Some(Value::Int(e)) = decode_scalar(exponent, state, pmap, r)? else {
                    continue;
                };
                let e = exponent_of(e).map_err(|err| format!("{name}: {err}"))?;
                let Some(Value::Int(m)) = decode_scalar(mantissa, state, pmap, r)? else {
                    return Err(DecodeError::Malformed(format!("{name}: no mantissa")));
                };
                set.add_field(
                    name,
                    Value::Decimal {
                        exponent: e,
                        mantissa: m,
                    },
                );
            }
            Instruction::Sequence { name, length, body } => {
                let Some(Value::UInt(len)) = decode_scalar(length, state, pmap, r)? else {
                    continue;
                };
                if len > 65536 {
                    return Err(DecodeError::Malformed(format!("{name}: length {len} too large")));
                }
                let mut entries = Vec::new();
                for _ in 0..len {
                    entries.push(decode_segment(body, state, r)?);
                }
                set.add_field(name, Value::Sequence(entries));
            }
            Instruction::Group {
                name,
                optional,
                body,
            } => {
                if *optional && !pmap.next() {
                    continue;
                }
                set.add_field(name, Value::Group(decode_segment(body, state, r)?));
            }
        }
    }
    Ok(())
}

fn decode_segment(
    body: &[Instruction],
    state: &mut State,
    r: &mut Reader,
) -> Result<FieldSet, DecodeError> {
    let mut pmap = if body.iter().any(Instruction::uses_pmap) {
        PresenceMap::decode(r)?
    } else {
        PresenceMap::default()
    };
    let mut set = FieldSet::new();
    decode_instructions(body, state, &mut pmap, r, &mut set)?;
    Ok(set)
}

fn decode_scalar(
    s: &Scalar,
    state: &mut State,
    pmap: &mut PresenceMap,
    r: &mut Reader,
) -> Result<Option<Value>, DecodeError> {
    match &s.op {
        Op::None => get_value(r, s),
        Op::Constant(c) => Ok((!s.optional || pmap.next()).then(|| c.clone())),
        Op::Default(default) => {
            if pmap.next() {
                get_value(r, s)
            } else {
                Ok(default.clone())
            }
        }
        Op::Copy(initial) | Op::Increment(initial) => {
            let value = if pmap.next() {
                get_value(r, s)?
            } else {
                state
                    .implied(s, initial)?
                    .ok_or_else(|| format!("{}: no previous value", s.name))?
            };
            state.remember(s, value.as_ref());
            Ok(value)
        }
        Op::Delta(initial) => {
            let value = get_delta(r, s, state.delta_base(s, initial))?;
            if let Some(v) = &value {
                state.remember(s, Some(v));
            }
            Ok(value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEPTH_XML: &str = include_str!("../../../examples/depth_feed_publisher/templates/depth.xml");
    const SIMPLE_XML: &str =
        include_str!("../../../examples/depth_feed_publisher/templates/Simple.xml");
    const COMPLEX_XML: &str =
        include_str!("../../../examples/depth_feed_publisher/templates/ComplexTemplates.xml");

    fn registry(text: &str) -> Arc<TemplateRegistry> {
        Arc::new(TemplateRegistry::parse(text).expect("templates parse"))
    }

    fn fields(list: Vec<(&str, Value)>) -> FieldSet {
        let mut set = FieldSet::new();
        for (name, value) in list {
            set.add_field(name, value);
        }
        set
    }

    fn ascii(s: &str) -> Value {
        Value::Ascii(s.to_string())
    }

    fn dec(exponent: i32, mantissa: i64) -> Value {
        Value::Decimal { exponent, mantissa }
    }

    /// Encode the messages into one stream, then decode them back one at a
    /// time, checking that a truncated message is reported as incomplete.
    fn round_trip(templates: &Arc<TemplateRegistry>, messages: &[(u32, FieldSet)]) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(Arc::clone(templates));
        let encoded: Vec<Vec<u8>> = messages
            .iter()
            .map(|(id, m)| encoder.encode_message(*id, m).expect("encode"))
            .collect();
        let stream = encoded.concat();
        let mut decoder = Decoder::new(Arc::clone(templates));
        let mut pos = 0;
        for ((id, message), bytes) in messages.iter().zip(&encoded) {
            let partial = &stream[pos..pos + bytes.len() - 1];
            assert_eq!(decoder.decode_message(partial).expect("partial"), None);
            let (got_id, got, used) = decoder
                .decode_message(&stream[pos..])
                .expect("decode")
                .expect("complete message");
            assert_eq!(got_id, *id);
            assert_eq!(&got, message);
            assert_eq!(used, bytes.len());
            pos += used;
        }
        assert_eq!(pos, stream.len());
        encoded
    }

    #[test]
    fn parses_template_files() {
        let names = |text| {
            let t = registry(text);
            t.template_names()
                .into_iter()
                .map(|(id, n)| (id, n.to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(DEPTH_XML), [(1, "Trade".into()), (2, "Depth".into())]);
        assert_eq!(names(SIMPLE_XML), [(1, "Quote".into())]);
        assert_eq!(
            names(COMPLEX_XML),
            [(1, "MarketData".into()), (2, "QuoteRequest".into()), (99, "Done".into())]
        );
        let complex = registry(COMPLEX_XML);
        assert!(complex.get(1).unwrap().reset);
        assert!(!complex.get(2).unwrap().reset);
    }

    #[test]
    fn depth_round_trip() {
        let templates = registry(DEPTH_XML);
        let trade = |seq: u64, symbol: &str, qty: u64, cost: u64| {
            fields(vec![
                ("MessageType", Value::UInt(22)),
                ("SequenceNumber", Value::UInt(seq)),
                ("Timestamp", Value::UInt(1_700_000_000)),
                ("Symbol", ascii(symbol)),
                ("Quantity", Value::UInt(qty)),
                ("Cost", Value::UInt(cost)),
            ])
        };
        let level = |n: u64, count: u64, price: u64, qty: u64| {
            fields(vec![
                ("LevelNum", Value::UInt(n)),
                ("OrderCount", Value::UInt(count)),
                ("Price", Value::UInt(price)),
                ("AggregateQty", Value::UInt(qty)),
            ])
        };
        let depth = |seq: u64, bids: Vec<FieldSet>, asks: Vec<FieldSet>| {
            fields(vec![
                ("MessageType", Value::UInt(11)),
                ("SequenceNumber", Value::UInt(seq)),
                ("Timestamp", Value::UInt(1_700_000_001)),
                ("Symbol", ascii("AAPL")),
                ("Bids", Value::Sequence(bids)),
                ("Asks", Value::Sequence(asks)),
            ])
        };
        round_trip(
            &templates,
            &[
                (1, trade(1, "AAPL", 100, 1_234_500)),
                (1, trade(2, "AAPL", 100, 1_234_500)),
                (2, depth(3, vec![level(0, 2, 12_340, 300), level(1, 1, 12_330, 100)], vec![])),
                (2, depth(4, vec![], vec![level(0, 1, 12_350, 50)])),
                (1, trade(6, "MSFT", 5, 99)),
            ],
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn md_entry(
        action: u64,
        level: Option<u64>,
        entry_type: &str,
        security_id: u64,
        rpt_seq: u64,
        px: Value,
        size: Option<i64>,
        orders: Option<u64>,
        net_chg: Option<Value>,
    ) -> FieldSet {
        let mut list = vec![("MDUpdateAction", Value::UInt(action))];
        if let Some(l) = level {
            list.push(("MDPriceLevel", Value::UInt(l)));
        }
        list.push(("MDEntryType", ascii(entry_type)));
        list.push(("SecurityIDSource", Value::UInt(9)));
        list.push(("SecurityID", Value::UInt(security_id)));
        list.push(("RptSeq", Value::UInt(rpt_seq)));
        list.push(("MDEntryPx", px));
        list.push(("MDEntryTime", Value::UInt(93_000_000)));
        if let Some(s) = size {
            list.push(("MDEntrySize", Value::Int(s)));
        }
        if let Some(o) = orders {
            list.push(("NumberOfOrders", Value::UInt(o)));
        }
        if security_id % 2 == 0 {
            list.push(("TradingSessionID", ascii("2")));
        }
        if let Some(n) = net_chg {
            list.push(("NetChgPrevDay", n));
        }
        if security_id % 2 == 0 {
            list.push(("TradeVolume", Value::UInt(1000)));
            list.push(("TickDirection", ascii("0")));
            list.push(("MatchEventIndicator", ascii("1")));
        } else {
            list.push(("TradeCondition", ascii("E")));
            list.push(("AggressorSide", Value::UInt(2)));
        }
        fields(list)
    }

    fn market_data(seq: u64, entries: Vec<FieldSet>) -> FieldSet {
        fields(vec![
            ("ApplVerID", ascii("1.0")),
            ("MessageType", ascii("X")),
            ("SenderCompID", ascii("Test Exchange")),
            ("MsgSeqNum", Value::UInt(seq)),
            ("SendingTime", Value::UInt(1_700_000_000)),
            ("TradeDate", Value::UInt(20_261_223)),
            ("MDEntries", Value::Sequence(entries)),
        ])
    }

    fn quote_request(seq: u64, req_id: Option<&str>, syms: Vec<FieldSet>) -> FieldSet {
        let mut list = vec![
            ("ApplVerID", ascii("1.0")),
            ("MessageType", ascii("R")),
            ("SenderCompID", ascii("Test Exchange")),
            ("MsgSeqNum", Value::UInt(seq)),
            ("SendingTime", Value::UInt(1_700_000_002)),
        ];
        if let Some(id) = req_id {
            list.push(("QuoteReqID", ascii(id)));
        }
        list.push(("RelatedSym", Value::Sequence(syms)));
        fields(list)
    }

    fn related_sym(qty: Option<u64>, side: Option<u64>, quote_type: u64, security_id: u64) -> FieldSet {
        let mut list = vec![("Symbol", ascii("[N/A]"))];
        if let Some(q) = qty {
            list.push(("OrderQty", Value::UInt(q)));
        }
        if let Some(s) = side {
            list.push(("Side", Value::UInt(s)));
        }
        list.push(("TransactTime", Value::UInt(1_700_000_003_000)));
        list.push(("QuoteType", Value::UInt(quote_type)));
        list.push(("SecurityID", Value::UInt(security_id)));
        list.push(("SecurityIDSource", Value::UInt(9)));
        fields(list)
    }

    #[test]
    fn complex_templates_round_trip() {
        let templates = registry(COMPLEX_XML);
        let entries1 = vec![
            md_entry(1, Some(1), "0", 100, 1, dec(-2, 12_345), Some(500), Some(3), Some(dec(-2, -25))),
            md_entry(1, Some(2), "0", 100, 2, dec(-2, 12_340), Some(-20), Some(1), None),
            md_entry(0, None, "1", 101, 3, dec(0, 124), None, None, Some(dec(1, 7))),
            md_entry(2, Some(1), "1", 101, 4, dec(-3, 123_500), Some(0), Some(0), Some(dec(-2, 0))),
        ];
        let entries2 = vec![md_entry(1, Some(1), "0", 102, 1, dec(-2, 12_345), Some(700), None, None)];
        let encoded = round_trip(
            &templates,
            &[
                (1, market_data(1, entries1.clone())),
                (1, market_data(2, entries2)),
                (
                    2,
                    quote_request(
                        3,
                        Some("REQ-1"),
                        vec![
                            related_sym(Some(10), None, 1, 48),
                            related_sym(None, Some(2), 0, 49),
                        ],
                    ),
                ),
                (2, quote_request(4, None, vec![])),
                (1, market_data(5, entries1.clone())),
                (99, fields(vec![("MessageType", ascii("99"))])),
            ],
        );
        // MarketData resets the dictionary, so a repeat encodes identically
        // apart from the template ID and sequence number.
        assert_eq!(encoded[0].len(), encoded[4].len());
        // Done is just a presence map and the template ID.
        assert_eq!(encoded[5], [0xc0, 0x80 | 99]);
    }

    #[test]
    fn integer_delta_wire_format() {
        let templates = registry(
            r#"<templates><template name="T" id="1">
                 <int32 name="A"><delta/></int32>
                 <uInt32 name="B" presence="optional"><delta value="10"/></uInt32>
               </template></templates>"#,
        );
        let msg = |a: i64, b: Option<u64>| {
            let mut list = vec![("A", Value::Int(a))];
            if let Some(b) = b {
                list.push(("B", Value::UInt(b)));
            }
            fields(list)
        };
        let encoded = round_trip(
            &templates,
            &[(1, msg(5, Some(10))), (1, msg(3, None)), (1, msg(-100, Some(4)))],
        );
        // Delta 5 from 0, then nullable delta 0 from the initial value 10.
        assert_eq!(encoded[0], [0xc0, 0x81, 0x85, 0x81]);
        // Delta -2, then NULL.
        assert_eq!(encoded[1], [0x80, 0xfe, 0x80]);
        // Delta -103 from 3, then -6 from 10 (NULL left the base unchanged).
        assert_eq!(encoded[2], [0x80, 0x7f, 0x99, 0xfa]);
    }

    #[test]
    fn decimal_operators_round_trip() {
        let templates = registry(
            r#"<templates><template name="D" id="3" dictionary="template">
                 <decimal name="Plain"/>
                 <decimal name="Copy"><copy value="1.5"/></decimal>
                 <decimal name="Default" presence="optional"><default value="2.50"/></decimal>
                 <decimal name="Delta"><delta/></decimal>
                 <decimal name="OptDelta" presence="optional"><delta/></decimal>
                 <decimal name="Const"><constant value="-3e2"/></decimal>
                 <decimal name="OptConst" presence="optional"><constant value="0.01"/></decimal>
                 <decimal name="Split" presence="optional">
                   <exponent><copy value="-2"/></exponent>
                   <mantissa><delta/></mantissa>
                 </decimal>
                 <decimal name="SplitConst"><exponent><constant value="-4"/></exponent></decimal>
               </template></templates>"#,
        );
        let msg = |copy: Value, default: Option<Value>, opt: Option<Value>, split: Option<Value>| {
            let mut list = vec![("Plain", dec(-63, i64::MIN)), ("Copy", copy)];
            if let Some(d) = default {
                list.push(("Default", d));
            }
            list.push(("Delta", dec(-1, 1005)));
            if let Some(o) = opt {
                list.push(("OptDelta", o));
            }
            list.push(("Const", dec(2, -3)));
            if split.is_some() {
                list.push(("OptConst", dec(-2, 1)));
            }
            if let Some(s) = split {
                list.push(("Split", s));
            }
            list.push(("SplitConst", dec(-4, 77)));
            fields(list)
        };
        round_trip(
            &templates,
            &[
                (3, msg(dec(-1, 15), Some(dec(-1, 25)), Some(dec(0, 0)), Some(dec(-2, 100)))),
                (3, msg(dec(-1, 15), None, None, None)),
                (3, msg(dec(5, -7), Some(dec(63, 1)), Some(dec(-63, -1)), Some(dec(-2, 99)))),
                (3, msg(dec(5, -7), Some(dec(-1, 25)), Some(dec(3, 9)), Some(dec(1, 99)))),
            ],
        );

        let mut encoder = Encoder::new(Arc::clone(&templates));
        let mut bad = msg(dec(0, 1), None, None, None);
        bad.replace_field("Const", dec(0, 1));
        assert!(encoder.encode_message(3, &bad).is_err());
        let mut bad = msg(dec(0, 1), None, None, None);
        bad.replace_field("Plain", dec(64, 1));
        assert!(encoder.encode_message(3, &bad).is_err());
        assert_eq!(parse_decimal("-1.2500").unwrap(), dec(-2, -125));
        assert_eq!(parse_decimal("0.000").unwrap(), dec(0, 0));
        assert!(parse_decimal("1.2.3").is_err());
    }

    #[test]
    fn string_delta_round_trip() {
        let templates = registry(
            r#"<templates><template name="S" id="4">
                 <string name="S"><delta/></string>
                 <string name="O" presence="optional"><delta value="base"/></string>
               </template></templates>"#,
        );
        let msg = |s: &str, o: Option<&str>| {
            let mut list = vec![("S", ascii(s))];
            if let Some(o) = o {
                list.push(("O", ascii(o)));
            }
            fields(list)
        };
        round_trip(
            &templates,
            &[
                (4, msg("ABCDEF", Some("base"))),
                (4, msg("ABCXYZ", None)),
                (4, msg("ZZABCXYZ", Some("database"))),
                (4, msg("", Some("data"))),
                (4, msg("Q", Some(""))),
                (4, msg("Q", Some("xdata"))),
            ],
        );
    }

    #[test]
    fn group_round_trip() {
        let templates = registry(
            r#"<templates><template name="G" id="7">
                 <uInt32 name="A"/>
                 <group name="Opt" presence="optional">
                   <uInt32 name="X"><copy/></uInt32>
                   <string name="Y"/>
                 </group>
                 <group name="Mand">
                   <int32 name="Z"/>
                   <group name="Inner" presence="optional">
                     <uInt64 name="W"><increment value="1"/></uInt64>
                   </group>
                 </group>
                 <sequence name="Seq">
                   <group name="InSeq" presence="optional"><string name="V"/></group>
                 </sequence>
               </template></templates>"#,
        );
        let msg = |opt: Option<(u64, &str)>, inner: Option<u64>, seq: Vec<Option<&str>>| {
            let mut list = vec![("A", Value::UInt(1))];
            if let Some((x, y)) = opt {
                list.push(("Opt", Value::Group(fields(vec![("X", Value::UInt(x)), ("Y", ascii(y))]))));
            }
            let mut mand = vec![("Z", Value::Int(-5))];
            if let Some(w) = inner {
                mand.push(("Inner", Value::Group(fields(vec![("W", Value::UInt(w))]))));
            }
            list.push(("Mand", Value::Group(fields(mand))));
            let entries = seq
                .into_iter()
                .map(|v| match v {
                    Some(v) => fields(vec![("InSeq", Value::Group(fields(vec![("V", ascii(v))])))]),
                    None => FieldSet::new(),
                })
                .collect();
            list.push(("Seq", Value::Sequence(entries)));
            fields(list)
        };
        let encoded = round_trip(
            &templates,
            &[
                (7, msg(Some((42, "a")), Some(1), vec![Some("v"), None])),
                (7, msg(None, None, vec![])),
                (7, msg(Some((42, "b")), Some(2), vec![None])),
                (7, msg(Some((43, "")), Some(9), vec![])),
            ],
        );
        // Without the optional groups: pmap with the Opt bit clear, A, then
        // Mand (its pmap for Inner, Z) and an empty Seq.
        assert_eq!(encoded[1], [0x80, 0x81, 0x80, 0xfb, 0x80]);

        let mut encoder = Encoder::new(templates);
        let missing = fields(vec![("A", Value::UInt(1)), ("Seq", Value::Sequence(vec![]))]);
        assert!(encoder.encode_message(7, &missing).is_err());
    }

    #[test]
    fn dictionaries_are_separate() {
        let templates = registry(
            r#"<templates>
                 <template name="A" id="1" dictionary="template"><uInt32 name="N"><copy/></uInt32></template>
                 <template name="B" id="2" dictionary="template"><uInt32 name="N"><copy/></uInt32></template>
                 <template name="C" id="3"><uInt32 name="N"><copy dictionary="shared" key="K"/></uInt32></template>
               </templates>"#,
        );
        let n = |v| fields(vec![("N", Value::UInt(v))]);
        let encoded = round_trip(&templates, &[(1, n(5)), (2, n(5)), (1, n(5)), (3, n(6))]);
        // Template B has its own dictionary, so N is sent again.
        assert_eq!(encoded[1], [0xe0, 0x82, 0x85]);
        // Back in A, N is implied by A's previous value.
        assert_eq!(encoded[2], [0xc0, 0x81]);
    }
}
