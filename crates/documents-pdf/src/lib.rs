//! PDF files of tax documents, set by Typst as a library.
//!
//! The template is part of the program. What people entered only reaches it as a
//! JSON value, so it is shown and never run. The template can open no other
//! file, no package and no network address: [`Desk`] does not offer any.
//!
//! The same document always becomes the same bytes.

mod fonts;
mod words;

use std::sync::LazyLock;

use resellermail_billing::{
    documents::{DocumentDetail, DocumentItem, DocumentKind},
    gstin::{Party, state_name},
};
use serde::Serialize;
use time::{Date, Duration};
use typst::{
    Library, LibraryExt, World,
    diag::{FileError, FileResult, SourceDiagnostic},
    foundations::{Bytes, Datetime, Dict, Duration as TypstDuration, Smart, Str, Value},
    layout::{Frame, FrameItem},
    syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot},
    text::{Font, FontBook},
    utils::LazyHash,
};
use typst_layout::PagedDocument;
use typst_pdf::{PdfOptions, Timestamp};

/// Memory and time grow with the items: about 800 MB and five seconds for these.
/// `billing` issues no longer invoices.
const MAX_ITEMS: usize = 5_000;
const TEMPLATE: &str = include_str!("template.typ");

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("the document has {0} items, which is too many")]
    TooLong(usize),
    #[error("the template cannot be read")]
    Template,
    #[error("a document cannot be written as JSON")]
    Data(#[from] serde_json::Error),
    /// What Typst says. May quote the template, but never the document.
    #[error("the document cannot be set: {0}")]
    Layout(String),
}

/// What the template shows, already in words. Field names are used in
/// `template.typ`.
#[derive(Serialize)]
struct Sheet<'a> {
    title: &'static str,
    number: &'a str,
    /// Name and value of each line next to the title.
    facts: Vec<(&'static str, String)>,
    seller: Address<'a>,
    buyer: Address<'a>,
    buyer_title: &'static str,
    /// Vouchers have no quantities.
    counts: bool,
    /// Which taxes have a column.
    central: bool,
    integrated: bool,
    items: Vec<Item<'a>>,
    totals: Vec<(&'static str, String)>,
    total: String,
    in_words: String,
    reason: Option<String>,
    advances: Vec<(&'a str, String, String)>,
    uncovered: Option<String>,
}

#[derive(Serialize)]
struct Address<'a> {
    name: String,
    lines: Vec<String>,
    state: String,
    gstin: Option<&'a str>,
}

#[derive(Serialize)]
struct Item<'a> {
    position: i16,
    description: String,
    period: Option<String>,
    sac: &'a str,
    net: String,
    cgst: String,
    sgst: String,
    igst: String,
    /// Of each half, if the tax is split.
    rate: String,
    total: String,
}

/// Without characters that are invisible or change the direction of what
/// follows, so that nobody can make a document look different from its text.
/// The joiners U+200C and U+200D stay: Indian scripts need them.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                    | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .collect()
}

fn state(code: &str) -> String {
    match state_name(code) {
        Some(name) => format!("{name} (code {code})"),
        None => format!("code {code}"),
    }
}

fn address(party: &Party) -> Address<'_> {
    Address {
        name: plain(&party.legal_name),
        lines: party
            .address
            .lines()
            .map(plain)
            .filter(|line| !line.trim().is_empty())
            .collect(),
        state: state(&party.state_code),
        gstin: party.gstin.as_deref(),
    }
}

fn item(item: &DocumentItem) -> Item<'_> {
    let split = item.igst_minor == 0;
    let total = [
        item.net_minor,
        item.cgst_minor,
        item.sgst_minor,
        item.igst_minor,
    ]
    .into_iter()
    .fold(0, i64::saturating_add);
    let period = item.period_start.zip(item.period_end).map(|(start, end)| {
        format!(
            "{} to {}",
            words::date(start),
            words::date(end - Duration::DAY)
        )
    });
    Item {
        position: item.position,
        description: plain(&item.description),
        period,
        sac: &item.sac,
        net: words::amount(item.net_minor),
        cgst: words::amount(item.cgst_minor),
        sgst: words::amount(item.sgst_minor),
        igst: words::amount(item.igst_minor),
        rate: words::percent(item.tax_rate_bp / if split { 2 } else { 1 }),
        total: words::amount(total),
    }
}

/// Number and day of a document that this one refers to.
fn reference(number: Option<&str>, day: Option<Date>) -> String {
    let number = number.unwrap_or("unknown");
    day.map_or_else(
        || number.to_owned(),
        |day| format!("{number} of {}", words::date(day)),
    )
}

fn sheet(detail: &DocumentDetail) -> Sheet<'_> {
    let document = &detail.document;
    let taxed = document.seller.gstin.is_some();
    let corrected = || reference(document.corrects_number.as_deref(), document.corrects_date);
    let mut facts = vec![("Date", words::date(document.issued_on))];
    let (title, buyer_title) = match document.kind {
        DocumentKind::Invoice => {
            if let Some(month) = document.month {
                facts.push(("For", words::month(month)));
            }
            (if taxed { "Tax invoice" } else { "Invoice" }, "Billed to")
        }
        DocumentKind::CreditNote => {
            facts.push(("For invoice", corrected()));
            ("Credit note", "Issued to")
        }
        DocumentKind::ReceiptVoucher => ("Receipt voucher", "Received from"),
        DocumentKind::RefundVoucher => {
            facts.push(("For voucher", corrected()));
            ("Refund voucher", "Refunded to")
        }
    };
    facts.push(("Place of supply", state(&document.place_of_supply)));
    if taxed {
        // The seller collects the tax itself.
        facts.push(("Reverse charge", "No".to_owned()));
    }
    let integrated = taxed && document.seller.state_code != document.place_of_supply;
    let mut totals = vec![("Taxable value", words::amount(document.net_minor))];
    if integrated {
        totals.push(("IGST", words::amount(document.igst_minor)));
    } else if taxed {
        totals.push(("CGST", words::amount(document.cgst_minor)));
        totals.push(("SGST", words::amount(document.sgst_minor)));
    } else {
        totals.clear();
    }
    let used = (detail.advances.iter()).fold(0_i64, |sum, a| sum.saturating_add(a.amount_minor));
    Sheet {
        title,
        number: &document.number,
        facts,
        seller: address(&document.seller),
        buyer: address(&document.buyer),
        buyer_title,
        counts: matches!(
            document.kind,
            DocumentKind::Invoice | DocumentKind::CreditNote
        ),
        central: taxed && !integrated,
        integrated,
        items: detail.items.iter().map(item).collect(),
        totals,
        total: words::amount(document.total_minor),
        in_words: words::in_words(document.total_minor),
        reason: document.reason.as_deref().map(plain),
        advances: detail
            .advances
            .iter()
            .map(|advance| {
                (
                    &*advance.number,
                    words::date(advance.issued_on),
                    words::amount(advance.amount_minor),
                )
            })
            .collect(),
        uncovered: (used > 0).then(|| words::amount(document.total_minor.saturating_sub(used))),
    }
}

/// All that a template can reach: itself, its input and the built-in fonts.
struct Desk {
    library: LazyHash<Library>,
    main: Source,
}

static BOOK: LazyLock<LazyHash<FontBook>> =
    LazyLock::new(|| LazyHash::new(FontBook::from_fonts(fonts::all())));

impl World for Desk {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }
    fn book(&self) -> &LazyHash<FontBook> {
        &BOOK
    }
    fn main(&self) -> FileId {
        self.main.id()
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main.id() {
            Ok(self.main.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }
    fn file(&self, _: FileId) -> FileResult<Bytes> {
        Err(FileError::AccessDenied)
    }
    fn font(&self, index: usize) -> Option<Font> {
        fonts::all().get(index).cloned()
    }
    /// The template cannot depend on the day on which it is run.
    fn today(&self, _: Option<TypstDuration>) -> Option<Datetime> {
        None
    }
}

fn explain(errors: impl IntoIterator<Item = SourceDiagnostic>) -> PdfError {
    let messages: Vec<String> = errors
        .into_iter()
        .map(|error| error.message.to_string())
        .collect();
    PdfError::Layout(messages.join("; "))
}

fn lay_out(detail: &DocumentDetail) -> Result<PagedDocument, PdfError> {
    let mut inputs = Dict::new();
    inputs.insert(
        "sheet".into(),
        Value::Str(Str::from(serde_json::to_string(&sheet(detail))?)),
    );
    let path = VirtualPath::new("template.typ").map_err(|_| PdfError::Template)?;
    let main = FileId::new(RootedPath::new(VirtualRoot::Project, path));
    let desk = Desk {
        library: LazyHash::new(Library::builder().with_inputs(inputs).build()),
        main: Source::new(main, TEMPLATE.to_owned()),
    };
    typst::compile::<PagedDocument>(&desk)
        .output
        .map_err(explain)
}

/// Whether some character has no picture in any font and is only a box.
fn has_gaps(frame: &Frame) -> bool {
    frame.items().any(|(_, item)| match item {
        FrameItem::Group(group) => has_gaps(&group.frame),
        FrameItem::Text(text) => text.glyphs.iter().any(|glyph| glyph.id == 0),
        _ => false,
    })
}

/// Takes a moment and, for a document with thousands of items, a lot of memory:
/// run it on a thread that may block, and one at a time.
pub fn render(detail: &DocumentDetail) -> Result<Vec<u8>, PdfError> {
    if detail.items.len() > MAX_ITEMS {
        return Err(PdfError::TooLong(detail.items.len()));
    }
    let result = write(detail);
    // Typst remembers results. They are of no use for another document and hold
    // names and addresses.
    typst::comemo::evict(0);
    result
}

fn write(detail: &DocumentDetail) -> Result<Vec<u8>, PdfError> {
    let document = &detail.document;
    let pages = lay_out(detail)?;
    if pages.pages().iter().any(|page| has_gaps(&page.frame)) {
        tracing::warn!(document = %document.id, "a document has characters without a font");
    }
    let day = document.issued_on;
    let options = PdfOptions {
        ident: Smart::Custom(document.id.to_string()),
        // A reseller's documents do not name the platform.
        creator: Smart::Custom(None),
        timestamp: Datetime::from_ymd(day.year(), day.month().into(), day.day())
            .map(Timestamp::new_utc),
        ..PdfOptions::default()
    };
    typst_pdf::pdf(&pages, &options).map_err(explain)
}

#[cfg(test)]
mod tests;
