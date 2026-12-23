// Everything variable comes from here, as strings. Never evaluate any of it.
#let sheet = json(bytes(sys.inputs.sheet))

#let quiet = rgb("#5b6470")
#let rule = 0.5pt + rgb("#c9ced6")
#let strong-rule = 0.8pt + rgb("#2b3440")

// A word that is wider than its column would run out of the page.
#let soft(value, longest: 16) = value.split(" ").map(word => {
  let letters = word.clusters()
  if letters.len() <= longest { word } else {
    letters.chunks(8).map(part => part.join()).join("\u{200b}")
  }
}).join(" ")

#set document(title: sheet.title + " " + sheet.number)
#set page(
  paper: "a4",
  margin: (x: 16mm, top: 16mm, bottom: 20mm),
  footer: context {
    set text(7.5pt, fill: quiet)
    line(length: 100%, stroke: rule)
    v(1mm)
    grid(
      columns: (1fr, auto),
      sheet.title + " " + sheet.number,
      [Page #counter(page).display() of #counter(page).final().first()],
    )
  },
)
#set text(
  font: (
    "Noto Sans", "Noto Sans Devanagari", "Noto Sans Bengali", "Noto Sans Gujarati",
    "Noto Sans Gurmukhi", "Noto Sans Kannada", "Noto Sans Malayalam", "Noto Sans Oriya",
    "Noto Sans Tamil", "Noto Sans Telugu",
  ),
  size: 9pt,
  lang: "en",
  region: "IN",
  hyphenate: false,
  fill: rgb("#1c232c"),
)
#set par(leading: 0.55em, spacing: 0.7em)

#let label(value) = text(7.5pt, fill: quiet, value)
#let party(who, size: 9pt) = {
  text(size, weight: "bold", soft(who.name, longest: 24))
  for part in who.lines {
    linebreak()
    soft(part, longest: 24)
  }
  linebreak()
  [State: ]
  who.state
  if who.gstin != none {
    linebreak()
    [GSTIN: ]
    text(weight: "bold", who.gstin)
  }
}

#grid(
  columns: (1fr, 74mm),
  column-gutter: 10mm,
  party(sheet.seller, size: 12pt),
  {
    set align(right)
    text(17pt, weight: "bold", sheet.title)
    v(1pt)
    text(11pt, weight: "bold", sheet.number)
  },
)
#v(5mm)
#line(length: 100%, stroke: strong-rule)
#v(1mm)
#grid(
  columns: (1fr, 74mm),
  column-gutter: 10mm,
  {
    label(sheet.buyer_title)
    linebreak()
    party(sheet.buyer)
  },
  grid(
    columns: (auto, 1fr),
    column-gutter: 5mm,
    row-gutter: 2.2mm,
    align: bottom,
    ..for (name, value) in sheet.facts {
      (label(name), align(right + bottom, value))
    },
  ),
)
#v(6mm)

#let columns = (
  ("#", auto, left),
  ("Description", 1fr, left),
  ("HSN/SAC", auto, left),
)
#if sheet.counts {
  columns.push(("Qty", auto, right))
  columns.push(("Unit price", auto, right))
}
#columns.push((if sheet.central or sheet.integrated { "Taxable value" } else { "Value" }, auto, right))
#if sheet.central {
  columns.push(("CGST", auto, right))
  columns.push(("SGST", auto, right))
}
#if sheet.integrated {
  columns.push(("IGST", auto, right))
}
#if sheet.central or sheet.integrated {
  columns.push(("Total", auto, right))
}

#let taxed(amount, rate) = {
  amount
  linebreak()
  label(rate + " %")
}

#{
  set text(8pt)
  table(
    columns: columns.map(column => column.at(1)),
    align: columns.map(column => column.at(2)),
    inset: (x: 1.6mm, y: 1.8mm),
    stroke: (x, y) => (
      top: if y == 0 { strong-rule },
      bottom: if y == 0 { strong-rule } else { rule },
    ),
    table.header(..columns.map(column => text(7.5pt, weight: "bold", column.at(0)))),
    ..for item in sheet.items {
      (
        [#item.position],
        {
          soft(item.description)
          if item.period != none {
            linebreak()
            label(item.period)
          }
        },
        item.sac,
      )
      if sheet.counts { ([1], item.net) }
      (item.net,)
      if sheet.central { (taxed(item.cgst, item.rate), taxed(item.sgst, item.rate)) }
      if sheet.integrated { (taxed(item.igst, item.rate),) }
      if sheet.central or sheet.integrated { (item.total,) }
    },
  )
}

#v(2mm)
#block(breakable: false, width: 100%, grid(
  columns: (1fr, 74mm),
  column-gutter: 10mm,
  {
    label("Total in words")
    linebreak()
    sheet.in_words
    if sheet.reason != none {
      v(2mm)
      label("Reason")
      linebreak()
      soft(sheet.reason, longest: 24)
    }
  },
  grid(
    columns: (1fr, auto),
    row-gutter: 2.2mm,
    align: (left, right),
    ..for (name, value) in sheet.totals { (name, "₹ " + value) },
    grid.cell(colspan: 2, line(length: 100%, stroke: strong-rule)),
    text(11pt, weight: "bold", "Total"),
    text(11pt, weight: "bold", "₹ " + sheet.total),
  ),
))

#if sheet.advances.len() > 0 {
  v(6mm)
  text(weight: "bold", "Paid in advance")
  v(-1mm)
  set text(8pt)
  table(
    columns: (auto, auto, auto),
    align: (left, left, right),
    inset: (x: 1.6mm, y: 1.4mm),
    stroke: (x, y) => (bottom: rule),
    table.header(..("Receipt voucher", "Date", "Used for this invoice").map(name => text(
      7.5pt,
      weight: "bold",
      name,
    ))),
    ..for (number, date, amount) in sheet.advances { (number, date, "₹ " + amount) },
    table.cell(colspan: 2)[Not covered by these vouchers],
    "₹ " + sheet.uncovered,
  )
}
