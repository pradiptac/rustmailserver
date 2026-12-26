//! Lists as files for spreadsheets.

/// More would hold up everybody else.
pub const MOST_LINES: usize = 100_000;
/// Read from the database in one go.
pub const LINES_AT_ONCE: i64 = 5_000;

#[derive(Debug, thiserror::Error)]
pub enum CsvError {
    #[error("more than 100,000 lines")]
    TooManyLines,
    #[error("cannot write a file: {0}")]
    Write(#[from] csv::Error),
}

/// A CSV file with a byte order mark, without which Excel shows wrong letters.
pub struct CsvFile {
    file: csv::Writer<Vec<u8>>,
    lines: usize,
}

impl CsvFile {
    pub fn new(head: &[&str]) -> Result<Self, CsvError> {
        let mut file = csv::Writer::from_writer(b"\xef\xbb\xbf".to_vec());
        file.write_record(head)?;
        Ok(Self { file, lines: 0 })
    }

    /// Texts can come from anybody, so all of them are made [`harmless`].
    pub fn line<T: AsRef<str>>(
        &mut self,
        cells: impl IntoIterator<Item = T>,
    ) -> Result<(), CsvError> {
        if self.lines == MOST_LINES {
            return Err(CsvError::TooManyLines);
        }
        self.lines += 1;
        let cells = cells.into_iter().map(|cell| harmless(cell.as_ref()));
        Ok(self.file.write_record(cells)?)
    }

    pub const fn lines(&self) -> usize {
        self.lines
    }

    pub fn finish(self) -> Result<Vec<u8>, CsvError> {
        self.file
            .into_inner()
            .map_err(|error| csv::Error::from(error.into_error()).into())
    }
}

/// A spreadsheet runs a text that begins like a formula. An apostrophe makes it text.
pub fn harmless(text: &str) -> String {
    if text.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']) {
        format!("'{text}")
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_cell_is_a_formula() {
        let mut file = CsvFile::new(&["A", "B"]).unwrap();
        file.line(["=1+1", "a,\"b\""]).unwrap();
        file.line(["+91 98", "@x"]).unwrap();
        let text = String::from_utf8(file.finish().unwrap()).unwrap();
        assert_eq!(text, "\u{feff}A,B\n'=1+1,\"a,\"\"b\"\"\"\n'+91 98,'@x\n");
    }

    #[test]
    fn a_file_has_an_end() {
        let mut file = CsvFile::new(&["A"]).unwrap();
        for _ in 0..MOST_LINES {
            file.line(["x"]).unwrap();
        }
        assert!(matches!(file.line(["x"]), Err(CsvError::TooManyLines)));
    }
}
