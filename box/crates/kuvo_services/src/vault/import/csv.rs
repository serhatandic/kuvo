//! Minimal zeroizing RFC 4180 CSV parser for password manager exports.
//!
//! Handles UTF-8 BOM, CRLF/LF/CR line endings, quoted fields, doubled quotes
//! (`""`), embedded newlines inside quotes, and exact character preservation
//! (including leading/trailing whitespace in passwords). Every cell is kept in
//! `Zeroizing<String>` so secret cells are wiped on drop.

use zeroize::Zeroizing;

pub(crate) const MAX_ROWS: usize = 100_000;
const MAX_COLS: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CsvError {
    UnclosedQuote,
    InvalidQuote,
    TooManyRows,
    TooManyColumns,
}

/// Parses CSV text into rows of zeroizing cells.
pub(crate) fn parse(input: &str) -> Result<Vec<Vec<Zeroizing<String>>>, CsvError> {
    let text = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut chars = text.chars().peekable();
    let mut rows: Vec<Vec<Zeroizing<String>>> = Vec::new();
    let mut row: Vec<Zeroizing<String>> = Vec::new();

    while chars.peek().is_some() {
        let mut cell = Zeroizing::new(String::new());
        if chars.peek() == Some(&'"') {
            // Quoted field (RFC 4180).
            chars.next();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        cell.push('"');
                    } else {
                        closed = true;
                        break;
                    }
                } else {
                    cell.push(ch);
                }
            }
            if !closed {
                return Err(CsvError::UnclosedQuote);
            }
            // After closing quote, only delimiter, line break, or EOF is valid.
            match chars.peek() {
                Some(&',') => {
                    chars.next();
                    push_cell(&mut row, cell)?;
                    if chars.peek().is_none() {
                        // Trailing comma before EOF produces a final empty field.
                        push_cell(&mut row, Zeroizing::new(String::new()))?;
                        push_row(&mut rows, std::mem::take(&mut row))?;
                    }
                }
                Some(&'\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    push_cell(&mut row, cell)?;
                    push_row(&mut rows, std::mem::take(&mut row))?;
                }
                Some(&'\n') => {
                    chars.next();
                    push_cell(&mut row, cell)?;
                    push_row(&mut rows, std::mem::take(&mut row))?;
                }
                None => {
                    push_cell(&mut row, cell)?;
                    push_row(&mut rows, std::mem::take(&mut row))?;
                }
                Some(_) => return Err(CsvError::InvalidQuote),
            }
        } else {
            // Unquoted field: keep exact characters until comma or line ending.
            let mut ended_with_comma = false;
            let mut ended_with_eol = false;
            while let Some(&ch) = chars.peek() {
                match ch {
                    ',' => {
                        chars.next();
                        ended_with_comma = true;
                        break;
                    }
                    '\r' => {
                        chars.next();
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                        ended_with_eol = true;
                        break;
                    }
                    '\n' => {
                        chars.next();
                        ended_with_eol = true;
                        break;
                    }
                    _ => {
                        chars.next();
                        cell.push(ch);
                    }
                }
            }
            push_cell(&mut row, cell)?;
            if ended_with_comma {
                if chars.peek().is_none() {
                    push_cell(&mut row, Zeroizing::new(String::new()))?;
                    push_row(&mut rows, std::mem::take(&mut row))?;
                }
            } else if ended_with_eol || chars.peek().is_none() {
                push_row(&mut rows, std::mem::take(&mut row))?;
            }
        }
    }

    if !row.is_empty() {
        push_row(&mut rows, row)?;
    }
    Ok(rows)
}

fn push_cell(row: &mut Vec<Zeroizing<String>>, cell: Zeroizing<String>) -> Result<(), CsvError> {
    if row.len() >= MAX_COLS {
        return Err(CsvError::TooManyColumns);
    }
    row.push(cell);
    Ok(())
}

fn push_row(
    rows: &mut Vec<Vec<Zeroizing<String>>>,
    row: Vec<Zeroizing<String>>,
) -> Result<(), CsvError> {
    if rows.len() >= MAX_ROWS {
        return Err(CsvError::TooManyRows);
    }
    rows.push(row);
    Ok(())
}
