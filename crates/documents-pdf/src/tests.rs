use resellermail_billing::documents::{Document, UsedAdvance};
use time::{Month, OffsetDateTime};
use uuid::Uuid;

use super::*;

fn day(year: i32, month: Month, day: u8) -> Date {
    Date::from_calendar_date(year, month, day).unwrap()
}

fn party(name: &str, address: &str, state: &str, gstin: Option<&str>) -> Party {
    Party {
        legal_name: name.into(),
        address: address.into(),
        state_code: state.into(),
        gstin: gstin.map(Into::into),
    }
}

fn line(position: i16, description: &str, net: i64, same_state: bool) -> DocumentItem {
    let half = net * 9 / 100;
    DocumentItem {
        position,
        charge: None,
        description: description.into(),
        period_start: Some(day(2027, Month::January, 5)),
        period_end: Some(day(2027, Month::February, 5)),
        sac: "998315".into(),
        tax_rate_bp: 1800,
        net_minor: net,
        cgst_minor: if same_state { half } else { 0 },
        sgst_minor: if same_state { half } else { 0 },
        igst_minor: if same_state { 0 } else { half * 2 },
    }
}

/// With totals that belong to its items.
fn document(kind: DocumentKind, buyer: Party, items: Vec<DocumentItem>) -> DocumentDetail {
    let add = |part: fn(&DocumentItem) -> i64| items.iter().map(part).sum::<i64>();
    let (net, cgst) = (add(|i| i.net_minor), add(|i| i.cgst_minor));
    let (sgst, igst) = (add(|i| i.sgst_minor), add(|i| i.igst_minor));
    DocumentDetail {
        document: Document {
            id: Uuid::from_u128(7),
            kind,
            number: "INV/26-27/000042".into(),
            issued_on: day(2027, Month::February, 1),
            reseller: None,
            customer: None,
            seller: party(
                "Himalaya Mail Services Private Limited",
                "4th Floor, Sunrise Tower\n12 MG Road, Andheri East\nMumbai 400069",
                "27",
                Some("27AAPFU0939F1ZV"),
            ),
            place_of_supply: buyer.state_code.clone(),
            place_of_supply_name: String::new(),
            buyer,
            currency: "INR".into(),
            net_minor: net,
            cgst_minor: cgst,
            sgst_minor: sgst,
            igst_minor: igst,
            total_minor: net + cgst + sgst + igst,
            corrects: None,
            corrects_number: None,
            corrects_date: None,
            reason: None,
            payment: None,
            month: None,
            created_at: OffsetDateTime::UNIX_EPOCH,
            pdf_ready: false,
        },
        items,
        advances: Vec::new(),
    }
}

fn neighbour() -> Party {
    party(
        "Konkan Web Works LLP",
        "7 Station Road\nPune 411001",
        "27",
        None,
    )
}

fn invoice() -> DocumentDetail {
    let items = vec![
        line(1, "Business 10 GB for Shree Traders", 12_345_600, true),
        line(
            2,
            "Business 10 GB with 25 further mailboxes for Gokul Dairy",
            99_950,
            true,
        ),
    ];
    let mut detail = document(DocumentKind::Invoice, neighbour(), items);
    detail.document.month = Some(day(2027, Month::January, 1));
    detail
}

/// The text of the file without the breaks that the layout makes.
fn read(pdf: &[u8]) -> String {
    let text = pdf_extract::extract_text_from_mem(pdf).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// For looking at it: `PDF_SAMPLES=<folder> cargo test`.
fn sample(name: &str, detail: &DocumentDetail) -> Vec<u8> {
    let pdf = render(detail).unwrap();
    if let Ok(folder) = std::env::var("PDF_SAMPLES") {
        std::fs::write(format!("{folder}/{name}.pdf"), &pdf).unwrap();
    }
    pdf
}

fn assert_complete(detail: &DocumentDetail) {
    let pages = lay_out(detail).unwrap();
    assert!(
        pages.pages().iter().all(|page| !has_gaps(&page.frame)),
        "a character has no picture"
    );
}

#[track_caller]
fn assert_shows(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "{part:?} is missing in {text}");
    }
}

#[test]
fn every_font_can_be_read() {
    assert_eq!(fonts::all().len(), 20);
}

#[test]
fn an_invoice_shows_what_the_law_asks_for() {
    let mut detail = invoice();
    detail.advances = vec![UsedAdvance {
        voucher: Uuid::nil(),
        number: "RCV/26-27/000007".into(),
        issued_on: day(2027, Month::January, 3),
        amount_minor: 10_000_000,
    }];
    let text = read(&sample("invoice", &detail));
    assert_shows(
        &text,
        &[
            "Tax invoice",
            "INV/26-27/000042",
            "1 Feb 2027",
            "January 2027",
            "Himalaya Mail Services Private Limited",
            "Mumbai 400069",
            "GSTIN: 27AAPFU0939F1ZV",
            "Konkan Web Works LLP",
            "Pune 411001",
            "Maharashtra (code 27)",
            "Reverse charge",
            "HSN/SAC",
            "998315",
            "Business 10 GB for Shree Traders",
            "5 Jan 2027 to 4 Feb 2027",
            "1,23,456.00",
            "11,111.04",
            "9 %",
            "1,45,678.08",
            "999.50",
            "89.95",
            // Totals
            "₹ 1,24,455.50",
            "₹ 11,200.99",
            "₹ 1,46,857.48",
            "Rupees One Lakh Forty-Six Thousand Eight Hundred Fifty-Seven and Forty-Eight Paise \
             Only",
            // Advances
            "RCV/26-27/000007",
            "3 Jan 2027",
            "₹ 1,00,000.00",
            "₹ 46,857.48",
            "Page 1 of 1",
        ],
    );
    assert!(!text.contains("IGST"));
    assert_complete(&detail);
}

#[test]
fn another_state_pays_the_integrated_tax() {
    let buyer = party(
        "தமிழ் வணிக நிறுவனம்",
        "12 Anna Salai\nChennai 600002",
        "33",
        Some("33AAPFU0939F1Z2"),
    );
    let detail = document(
        DocumentKind::Invoice,
        buyer,
        vec![line(1, "Starter", 100_000, false)],
    );
    let text = read(&sample("integrated", &detail));
    assert_shows(
        &text,
        &[
            "IGST",
            "18 %",
            "180.00",
            "1,180.00",
            "Tamil Nadu (code 33)",
            "33AAPFU0939F1Z2",
        ],
    );
    assert!(!text.contains("CGST") && !text.contains("SGST"));
}

#[test]
fn without_a_registration_there_is_no_tax() {
    let mut detail = invoice();
    detail.document.seller.gstin = None;
    for item in &mut detail.items {
        (item.tax_rate_bp, item.cgst_minor, item.sgst_minor) = (0, 0, 0);
    }
    let document = &mut detail.document;
    (document.cgst_minor, document.sgst_minor) = (0, 0);
    document.total_minor = document.net_minor;
    let text = read(&sample("untaxed", &detail));
    assert_shows(&text, &["Invoice INV", "1,24,455.50"]);
    for word in ["Tax", "GST", "Reverse", "%"] {
        assert!(!text.contains(word), "{word}: {text}");
    }
}

#[test]
fn corrections_and_vouchers_name_what_they_are_about() {
    let one = |kind, number: &str| {
        let mut detail = document(kind, neighbour(), vec![line(1, "Advance", 10_000, true)]);
        detail.document.number = number.into();
        detail.items[0].period_start = None;
        detail
    };
    let mut detail = one(DocumentKind::CreditNote, "CRN/26-27/000001");
    detail.document.corrects_number = Some("INV/26-27/000042".into());
    detail.document.corrects_date = Some(day(2027, Month::February, 1));
    detail.document.reason = Some("Two mailboxes were never set up".into());
    let text = read(&sample("credit-note", &detail));
    let parts = [
        "Credit note CRN/26-27/000001",
        "INV/26-27/000042 of 1 Feb 2027",
        "Two mailboxes were never set up",
        "118.00",
    ];
    assert_shows(&text, &parts);

    let detail = one(DocumentKind::ReceiptVoucher, "RCV/26-27/000007");
    let text = read(&sample("receipt-voucher", &detail));
    assert_shows(
        &text,
        &[
            "Receipt voucher RCV/26-27/000007",
            "Received from",
            "118.00",
        ],
    );
    assert!(!text.contains("Qty"));

    let mut detail = one(DocumentKind::RefundVoucher, "RFV/26-27/000001");
    detail.document.corrects_number = Some("RCV/26-27/000007".into());
    detail.document.corrects_date = Some(day(2027, Month::January, 3));
    let text = read(&sample("refund-voucher", &detail));
    assert_shows(
        &text,
        &[
            "Refund voucher",
            "RCV/26-27/000007 of 3 Jan 2027",
            "Refunded to",
        ],
    );
}

const SCRIPTS: [&str; 11] = [
    "Müller & Søn “Ltd” – № 5 ₹",
    "हिमालय क्षेत्र प्रौद्योगिकी सेवाएँ, श्री मार्ग १२३",
    "বাংলা প্রযুক্তি প্রতিষ্ঠান, কলকাতা ১২৩",
    "ગુજરાત ઈન્ટરનેટ સેવાઓ, અમદાવાદ ૧૨૩",
    "ਪੰਜਾਬ ਮੇਲ ਸੇਵਾਵਾਂ, ਲੁਧਿਆਣਾ ੧੨੩",
    "ಕರ್ನಾಟಕ ತಂತ್ರಜ್ಞಾನ ಸೇವೆಗಳು, ಬೆಂಗಳೂರು ೧೨೩",
    "കേരള സാങ്കേതിക സേവനങ്ങൾ, തിരുവനന്തപുരം",
    "ଓଡ଼ିଶା ମେଲ୍ ସେବା, ଭୁବନେଶ୍ୱର ୧୨୩",
    "தமிழ்நாடு மின்னஞ்சல் சேவைகள், சென்னை",
    "తెలుగు సాంకేతిక సేవలు, హైదరాబాద్ ౧౨౩",
    "मराठी र्‍ह आणि क्‌ष",
];

#[test]
fn the_scripts_of_india_have_pictures() {
    let items: Vec<_> = (1..)
        .zip(SCRIPTS)
        .map(|(position, text)| line(position, text, 10_000, true))
        .collect();
    let buyer = party(SCRIPTS[1], &SCRIPTS.join("\n"), "27", None);
    let detail = document(DocumentKind::Invoice, buyer, items);
    assert_complete(&detail);
    sample("scripts", &detail);
    // And the test notices a missing one.
    let mut detail = invoice();
    detail.document.buyer.legal_name = "漢字".into();
    let pages = lay_out(&detail).unwrap();
    assert!(pages.pages().iter().any(|page| has_gaps(&page.frame)));
    assert!(render(&detail).is_ok());
}

/// All of it, or some of it cut in pieces, but never run.
#[test]
fn what_people_enter_stays_text() {
    let hostile = [
        "#import \"@preview/evil:1.0.0\": *",
        "#read(\"/etc/passwd\") #panic(\"x\") #sys.inputs",
        "$ x^2 $ *bold* _it_ `raw` = Title",
        "\\ \\u{41} \\# // no comment /* nor this */",
        "<label> @ref [c] ]] )) }} \"quoted\" 'single' ~ -- ... https://evil.test",
        "\"}, \"total\": \"0.00\", {\"",
    ];
    let mut detail = invoice();
    detail.document.buyer.legal_name = hostile[0].into();
    detail.document.buyer.address = hostile.join("\n");
    detail.document.reason = Some(hostile[1].into());
    for (item, text) in detail.items.iter_mut().zip([hostile[2], hostile[4]]) {
        item.description = text.into();
    }
    let text = read(&sample("hostile", &detail)).replace('\u{200b}', "");
    let bare = |text: &str| text.split_whitespace().collect::<String>();
    for part in hostile {
        assert!(bare(&text).contains(&bare(part)), "{part} in {text}");
    }
    assert_shows(&text, &["₹ 1,46,857.48"]);
    assert!(!text.contains("root:"));
    let pages = lay_out(&detail).unwrap();
    fn linked(frame: &Frame) -> bool {
        frame.items().any(|(_, item)| match item {
            FrameItem::Group(group) => linked(&group.frame),
            FrameItem::Link(..) => true,
            _ => false,
        })
    }
    assert!(!pages.pages().iter().any(|page| linked(&page.frame)));
}

#[test]
fn marks_cannot_turn_text_around() {
    let mut detail = invoice();
    detail.document.buyer.legal_name =
        "Acme \u{202e}00.1 latoT\u{202c} \u{200f}\u{2067}Ltd\0".into();
    assert_eq!(sheet(&detail).buyer.name, "Acme 00.1 latoT Ltd");
    let text = read(&render(&detail).unwrap());
    assert_shows(&text, &["Acme 00.1 latoT Ltd"]);
}

/// No glyph is outside of the margins.
fn stays_on_the_page(detail: &DocumentDetail) -> bool {
    fn widest(frame: &Frame, x: f64) -> f64 {
        frame
            .items()
            .map(|(at, item)| match item {
                FrameItem::Group(group) => widest(&group.frame, x + at.x.to_mm()),
                FrameItem::Text(text) => x + at.x.to_mm() + text.width().to_mm(),
                _ => 0.0,
            })
            .fold(0.0, f64::max)
    }
    let pages = lay_out(detail).unwrap();
    pages
        .pages()
        .iter()
        .all(|page| widest(&page.frame, 0.0) <= 194.5)
}

#[test]
fn the_longest_texts_and_amounts_fit() {
    let mut detail = invoice();
    let word = "W".repeat(200);
    let buyer = &mut detail.document.buyer;
    buyer.legal_name = word.clone();
    buyer.address = format!("{}\n{}", "ക്ഷ".repeat(100), "x".repeat(199));
    detail.document.reason = Some("m".repeat(500));
    detail.items = vec![line(1, &"W".repeat(500), 100_000_000_000, true)];
    sample("longest", &detail);
    assert!(stays_on_the_page(&detail));
    assert!(read(&render(&detail).unwrap()).contains("1,00,00,00,000.00"));
}

#[test]
fn many_lines_go_on_several_pages() {
    let items: Vec<_> = (1..=120)
        .map(|n| line(n, &format!("Business 10 GB for customer {n}"), 10_000, true))
        .collect();
    let detail = document(DocumentKind::Invoice, neighbour(), items);
    let pages = lay_out(&detail).unwrap().pages().len();
    assert!((4..=8).contains(&pages), "{pages}");
    let text = read(&sample("many", &detail));
    for page in 1..=pages {
        assert_shows(&text, &[&format!("Page {page} of {pages}")]);
    }
    // The reader sees no space where a line ends.
    for n in 1..=120 {
        assert_shows(&text, &[&format!("customer {n}5 Jan 2027")]);
    }
    assert_eq!(text.matches("Taxable value").count(), pages + 1);
}

#[test]
fn the_same_document_becomes_the_same_bytes() {
    let (first, second) = (render(&invoice()).unwrap(), render(&invoice()).unwrap());
    assert_eq!(first, second);
    let mut other = invoice();
    other.document.id = Uuid::from_u128(8);
    assert_ne!(render(&other).unwrap(), first);
    assert!(first.starts_with(b"%PDF-"));
}

#[test]
fn a_document_that_needs_too_much_memory_is_refused() {
    let items = vec![line(1, "Plan", 100, true); MAX_ITEMS + 1];
    let detail = document(DocumentKind::Invoice, neighbour(), items);
    assert!(matches!(render(&detail), Err(PdfError::TooLong(5_001))));
}
