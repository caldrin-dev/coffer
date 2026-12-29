//! The reader: text, a layout and the household's today in; the currency and
//! the lines, or the first error, out. Every pass over the text is linear.

use coffer_domain::money::{Currency, DecimalAmount, Money};
use coffer_domain::text::is_format_char;
use csv::StringRecord;
use jiff::civil::Date;

use super::{DateOrder, Flow, Layout, Line, Sign, Statement};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_LINES: u32 = 5_000;
const MAX_COLUMNS: usize = 32;
/// The most days between the earliest and latest date of the final lines.
const MAX_SPAN_DAYS: i64 = 400;
const MAX_INTEGER_DIGITS: usize = 12;
const MAX_DESCRIPTION_CHARS: usize = 500;
const MAX_MERCHANT_CHARS: usize = 200;
const MAX_BUYER_CHARS: usize = 100;

/// Why a statement's file is refused. More may be added: read one you don't know as a file coffer
/// can't take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = StatementRefusal)]
#[non_exhaustive]
pub enum Code {
    /// It isn't text, or isn't CSV.
    NotText,
    /// It is over 1 MiB, 5,000 lines or 32 columns.
    TooLarge,
    /// It has none of the columns of an Apple Card export.
    NotThisFile,
    MissingColumn,
    RepeatedColumn,
    /// A line has fewer or more fields than the header.
    UnevenRow,
    BadDate,
    /// Its final lines are more than 400 days apart.
    TooLong,
    BadAmount,
    /// The type of a line is a word coffer doesn't know.
    UnknownType,
    /// The type of a line says money in and its amount money out, or the other way round.
    SignDisagrees,
    /// A text of a line is empty, too long or holds a control character.
    BadText,
    /// No line has a clearing date yet.
    NothingFinal,
}

impl Code {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotText => "not_text",
            Self::TooLarge => "too_large",
            Self::NotThisFile => "not_this_file",
            Self::MissingColumn => "missing_column",
            Self::RepeatedColumn => "repeated_column",
            Self::UnevenRow => "uneven_row",
            Self::BadDate => "bad_date",
            Self::TooLong => "too_long",
            Self::BadAmount => "bad_amount",
            Self::UnknownType => "unknown_type",
            Self::SignDisagrees => "sign_disagrees",
            Self::BadText => "bad_text",
            Self::NothingFinal => "nothing_final",
        }
    }
}

/// The first thing wrong with a file. It holds no value from the file, and
/// nothing the CSV parser said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("statement refused: {}", .code.as_str())]
pub struct ReadError {
    pub code: Code,
    /// A column name of the layout.
    pub column: Option<&'static str>,
    /// A line of the file, from 1.
    pub line: Option<u32>,
}

impl ReadError {
    fn of_file(code: Code) -> Self {
        Self {
            code,
            column: None,
            line: None,
        }
    }

    fn at(code: Code, line: u32) -> Self {
        Self {
            code,
            column: None,
            line: Some(line),
        }
    }

    fn in_column(code: Code, column: &'static str, line: u32) -> Self {
        Self {
            code,
            column: Some(column),
            line: Some(line),
        }
    }
}

/// Reads a statement. A day after the one following `today` is refused.
///
/// # Errors
/// Returns the first [`ReadError`]; nothing of a refused file is kept.
pub fn read(text: &[u8], layout: &Layout, today: Date) -> Result<Statement, ReadError> {
    if text.len() > MAX_BYTES {
        return Err(ReadError::of_file(Code::TooLarge));
    }
    let text = std::str::from_utf8(text).map_err(|error| {
        ReadError::at(
            Code::NotText,
            LineNumbers::new(text).at(error.valid_up_to()),
        )
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // The parser would drop a second mark itself, and read another text than
    // the one whose quotes were checked.
    if text.starts_with('\u{feff}') {
        return Err(ReadError::at(Code::NotText, 1));
    }
    let text = text.as_bytes();
    check_quotes(text)?;

    let mut records = Records {
        reader: csv::ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .from_reader(text),
        lines: LineNumbers::new(text),
    };
    let mut record = StringRecord::new();

    let header_line = records.next(&mut record)?.unwrap_or(1);
    let columns = Columns::find(&record, layout, header_line)?;
    let rules = Rules {
        layout,
        columns,
        latest: today.tomorrow().unwrap_or(today),
    };
    let mut statement = Statement {
        currency: rules.columns.currency,
        lines: Vec::new(),
        not_final: 0,
    };
    let mut rows = 0;
    let mut span = None;
    while let Some(number) = records.next(&mut record)? {
        rows += 1;
        if rows > MAX_LINES {
            return Err(ReadError::at(Code::TooLarge, number));
        }
        if record.len() != rules.columns.count {
            return Err(ReadError::at(Code::UnevenRow, number));
        }
        match rules.line(&record, number)? {
            Some(line) => {
                span = Some(rules.widened(span, &line)?);
                statement.lines.push(line);
            }
            None => statement.not_final += 1,
        }
    }
    if statement.lines.is_empty() {
        return Err(ReadError::of_file(Code::NothingFinal));
    }
    Ok(statement)
}

struct Records<'a> {
    reader: csv::Reader<&'a [u8]>,
    lines: LineNumbers<'a>,
}

impl Records<'_> {
    /// Reads the next record and says which line it starts on, or `None` at
    /// the end.
    fn next(&mut self, record: &mut StringRecord) -> Result<Option<u32>, ReadError> {
        let from = self.reader.position().byte();
        // The parser's message is dropped: it can quote the file.
        let more = self
            .reader
            .read_record(record)
            .map_err(|_| ReadError::of_file(Code::NotText))?;
        if !more {
            return Ok(None);
        }
        // The position is where the parser started, which can be before blank
        // lines or between the two bytes of a line end.
        let mut start = usize::try_from(from).unwrap_or(usize::MAX);
        while matches!(self.lines.text.get(start), Some(b'\r' | b'\n')) {
            start += 1;
        }
        Ok(Some(self.lines.at(start)))
    }
}

/// Line numbers of offsets asked for in increasing order.
struct LineNumbers<'a> {
    text: &'a [u8],
    offset: usize,
    line: u32,
}

impl<'a> LineNumbers<'a> {
    fn new(text: &'a [u8]) -> Self {
        Self {
            text,
            offset: 0,
            line: 1,
        }
    }

    fn at(&mut self, offset: usize) -> u32 {
        while self.offset < offset.min(self.text.len()) {
            let ends_line = match self.text.get(self.offset) {
                Some(b'\n') => true,
                Some(b'\r') => self.text.get(self.offset + 1) != Some(&b'\n'),
                _ => false,
            };
            if ends_line {
                self.line = self.line.saturating_add(1);
            }
            self.offset += 1;
        }
        self.line
    }
}

/// Refuses a quoted field that is never closed, or closed before its end. The
/// parser takes both, and would keep other text than the file's.
fn check_quotes(text: &[u8]) -> Result<(), ReadError> {
    #[derive(Clone, Copy)]
    enum At {
        FieldStart,
        Unquoted,
        Quoted { opened: usize },
        QuoteInQuoted { opened: usize },
    }
    let broken = |offset| ReadError::at(Code::NotText, LineNumbers::new(text).at(offset));
    let mut at = At::FieldStart;
    for (offset, &byte) in text.iter().enumerate() {
        let ends_field = matches!(byte, b',' | b'\r' | b'\n');
        at = match at {
            At::FieldStart if byte == b'"' => At::Quoted { opened: offset },
            At::FieldStart | At::Unquoted if ends_field => At::FieldStart,
            At::FieldStart | At::Unquoted => At::Unquoted,
            At::Quoted { opened } if byte == b'"' => At::QuoteInQuoted { opened },
            At::Quoted { opened } => At::Quoted { opened },
            At::QuoteInQuoted { opened } if byte == b'"' => At::Quoted { opened },
            At::QuoteInQuoted { .. } if ends_field => At::FieldStart,
            At::QuoteInQuoted { .. } => return Err(broken(offset)),
        };
    }
    match at {
        At::Quoted { opened } => Err(broken(opened)),
        _ => Ok(()),
    }
}

/// Where the header put each column.
struct Columns {
    count: usize,
    currency: Currency,
    made_on: usize,
    cleared_on: usize,
    description: usize,
    merchant: usize,
    kind: usize,
    amount: usize,
    buyer: usize,
}

impl Columns {
    fn find(header: &StringRecord, layout: &Layout, line: u32) -> Result<Self, ReadError> {
        if header.len() > MAX_COLUMNS {
            return Err(ReadError::at(Code::TooLarge, line));
        }
        let currency_of = |title: &str| {
            let code = title
                .strip_prefix(layout.amount_before)?
                .strip_suffix(layout.amount_after)?;
            Currency::parse(code).ok()
        };
        // The column's place, `None` when it is absent.
        let place = |name: &'static str| {
            let mut places = header.iter().enumerate().filter(|&(_, title)| {
                if name == layout.amount {
                    currency_of(title).is_some()
                } else {
                    title == name
                }
            });
            match (places.next(), places.next()) {
                (found, None) => Ok(found.map(|(index, _)| index)),
                _ => Err(ReadError::in_column(Code::RepeatedColumn, name, line)),
            }
        };
        let names = [
            layout.made_on,
            layout.cleared_on,
            layout.description,
            layout.merchant,
            layout.kind,
            layout.amount,
            layout.buyer,
        ];
        if names.iter().all(|&name| place(name) == Ok(None)) {
            return Err(ReadError::at(Code::NotThisFile, line));
        }
        for name in names {
            place(name)?;
        }
        let missing = |name| ReadError::in_column(Code::MissingColumn, name, line);
        let column = |name| place(name)?.ok_or_else(|| missing(name));
        let amount = column(layout.amount)?;
        Ok(Self {
            count: header.len(),
            currency: header
                .get(amount)
                .and_then(currency_of)
                .ok_or_else(|| missing(layout.amount))?,
            made_on: column(layout.made_on)?,
            cleared_on: column(layout.cleared_on)?,
            description: column(layout.description)?,
            merchant: column(layout.merchant)?,
            kind: column(layout.kind)?,
            amount,
            buyer: column(layout.buyer)?,
        })
    }
}

/// What a line is checked against.
struct Rules<'a> {
    layout: &'a Layout,
    columns: Columns,
    /// The latest day a line may name.
    latest: Date,
}

impl Rules<'_> {
    /// The line, checked whole; `None` when it is not final.
    fn line(&self, record: &StringRecord, number: u32) -> Result<Option<Line>, ReadError> {
        let (layout, columns) = (self.layout, &self.columns);
        let field = |index| record.get(index).unwrap_or_default();
        let refuse = |code, column| ReadError::in_column(code, column, number);

        let date = |index, column| {
            self.date(field(index))
                .ok_or_else(|| refuse(Code::BadDate, column))
        };
        let made_on = date(columns.made_on, layout.made_on)?;
        let cleared_on = match field(columns.cleared_on) {
            "" => None,
            _ => Some(date(columns.cleared_on, layout.cleared_on)?),
        };

        // A text without format characters, which show nothing, and then
        // without surrounding whitespace; `None` when nothing is left.
        let text = |index, column, max| {
            let value: &str = field(index);
            let shown: String = value.chars().filter(|&c| !is_format_char(c)).collect();
            let trimmed = shown.trim();
            if value.chars().any(char::is_control) || trimmed.chars().count() > max {
                return Err(refuse(Code::BadText, column));
            }
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        };
        let description = text(
            columns.description,
            layout.description,
            MAX_DESCRIPTION_CHARS,
        )?
        .ok_or_else(|| refuse(Code::BadText, layout.description))?;
        let merchant = text(columns.merchant, layout.merchant, MAX_MERCHANT_CHARS)?;
        let buyer = text(columns.buyer, layout.buyer, MAX_BUYER_CHARS)?;

        let amount_raw = field(columns.amount);
        let (sign, magnitude) = magnitude(amount_raw, columns.currency)
            .ok_or_else(|| refuse(Code::BadAmount, layout.amount))?;
        let word = field(columns.kind);
        let mut rows = layout
            .types
            .iter()
            .filter(|row| row.word == word)
            .peekable();
        if rows.peek().is_none() {
            return Err(refuse(Code::UnknownType, layout.kind));
        }
        let flow = rows
            .find(|row| row.sign == sign)
            .ok_or_else(|| refuse(Code::SignDisagrees, layout.amount))?
            .flow;

        Ok(cleared_on.map(|cleared_on| Line {
            number,
            made_on,
            cleared_on,
            amount: Money {
                minor_units: match flow {
                    Flow::Out => -magnitude,
                    Flow::In => magnitude,
                },
                currency: columns.currency,
            },
            amount_raw: amount_raw.to_owned(),
            description,
            merchant,
            buyer,
        }))
    }

    /// The first and last date of the final lines, `line` included.
    fn widened(&self, span: Option<(Date, Date)>, line: &Line) -> Result<(Date, Date), ReadError> {
        let (mut first, mut last) = span.unwrap_or((line.made_on, line.made_on));
        for (date, column) in [
            (line.made_on, self.layout.made_on),
            (line.cleared_on, self.layout.cleared_on),
        ] {
            first = first.min(date);
            last = last.max(date);
            if last.duration_since(first).as_hours() / 24 > MAX_SPAN_DAYS {
                return Err(ReadError::in_column(Code::TooLong, column, line.number));
            }
        }
        Ok((first, last))
    }

    /// A date of the layout's form, no later than [`Self::latest`].
    fn date(&self, value: &str) -> Option<Date> {
        let form = self.layout.date_form;
        let mut parts = value.split(form.separator);
        let (first, second, third) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let (year, month, day) = match form.order {
            DateOrder::MonthDayYear => (third, first, second),
            DateOrder::DayMonthYear => (third, second, first),
            DateOrder::YearMonthDay => (first, second, third),
        };
        let number = |part: &str, width| {
            (part.len() == width && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<i16>().ok())
                .flatten()
        };
        let date = Date::new(
            number(year, 4)?,
            i8::try_from(number(month, 2)?).ok()?,
            i8::try_from(number(day, 2)?).ok()?,
        )
        .ok()?;
        (date <= self.latest).then_some(date)
    }
}

/// An amount's sign and its size in minor units: an optional `-`, 1 to 12
/// digits and, if there is a point, exactly the currency's decimals. Never
/// zero.
fn magnitude(value: &str, currency: Currency) -> Option<(Sign, i64)> {
    let (sign, unsigned) = match value.strip_prefix('-') {
        Some(unsigned) => (Sign::Negative, unsigned),
        None => (Sign::Positive, value),
    };
    let (integer, decimals) = match unsigned.split_once('.') {
        Some((integer, decimals)) => (integer, Some(decimals)),
        None => (unsigned, None),
    };
    // The parse below would take a second `-`.
    if unsigned.starts_with('-')
        || integer.len() > MAX_INTEGER_DIGITS
        || decimals.is_some_and(|d| d.len() != usize::from(currency.exponent()))
    {
        return None;
    }
    let minor = DecimalAmount::parse(unsigned)
        .ok()?
        .to_minor_units(currency)
        .ok()?;
    (minor != 0).then_some((sign, minor))
}
