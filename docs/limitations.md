# Known limitations

Data that can be lost or misread today, one line per open issue of the [Fase 10](https://github.com/zen-sol/cellstream/milestone/3) and [Fase 11](https://github.com/zen-sol/cellstream/milestone/4) milestones that loses data, plus the limits by design; each fix removes its line.

### Editing with `Editor`

- Rows and columns cannot be inserted or deleted yet ([#889](https://github.com/zen-sol/cellstream/issues/889)).
- `removeSheet()` is an `EditRefused` when a formula, data validation, conditional format, chart or pivot table of another sheet cites the sheet, or a defined name in use does. Removing any sheet is refused too in an xlsx or xls with VBA macros or shared between users, and in an ods with tracked changes. Internal links and `INDIRECT` to a removed sheet are left pointing nowhere.
- `renameSheet()` changes the name where the file cites the sheet, but not in texts, such as `INDIRECT("Old!A1")`, nor in macros.
- `mergeCells()` is an `EditRefused` when a cell that it would hide has a value: empty that cell to lose it.
- csv: a new sheet name, column widths, merged cells and document properties are discarded, and `addSheet()` and `removeSheet()` are an `InvalidUsage`.
- After a change of a value or a formula, in xlsx and ods **every formula of the file loses its result**, so that it is not left wrong: cellstream, and any program that does not calculate, reads those cells with no value until Excel or LibreOffice saves the file again. A changed file that has formulas also goes to automatic calculation, even if it was manual, and Excel asks to save it on closing. An xls keeps the old results, which cellstream, and any program that does not calculate, goes on reading until Excel or LibreOffice saves the file.
- Pivot tables are kept, and show the old data until they are refreshed. Writing into one is an `EditRefused`.
- Tables of Excel: rows added just below one without a totals row make it larger, but its calculated columns are not filled, and a header cannot be renamed ([#887](https://github.com/zen-sol/cellstream/issues/887)). Ranges in formulas do not grow: `=SUM(B2:B10)` stays as it is.
- A cell hidden by a merge, and a cell of an array formula other than the first, cannot be written (`EditRefused`).
- A file with a digital signature does not open (`EditRefused`), and an encrypted xlsx or ods is saved with AES-256, even if it had a weaker encryption.
- ods: a hyperlink is part of the text of its cell, so a new value takes it away, while in xlsx it stays. A dynamic array formula becomes a classic one. The tables of Excel are database ranges: rows added just below a named one make it larger, unless it has a totals row, and its header can be changed. A new style that ods cannot write is approximated, and a number format given to a cell that already holds a date does not turn it into a number: Excel goes on showing the date.
- xls: a changed file is saved only in clear (`removePassword`), because cellstream writes no encrypted xls. Tables of Excel do not grow, and their cells, header included, are written as any other; a new array formula in one is an `EditRefused`. The palette does not change: a new color of a run of Rich Text is the nearest one of the file. A new formula cannot use a defined name ([#899](https://github.com/zen-sol/cellstream/issues/899)). Each row added with `appendRow()` keeps about 60 bytes in memory, 65,536 rows at most ([#902](https://github.com/zen-sol/cellstream/issues/902)).
- [#904](https://github.com/zen-sol/cellstream/issues/904): an ISO-2022-JP file that leaves JIS X 0201 Roman open across lines, without going back to ASCII, can show a new `\` or `~` as `¥` or `‾`.
- [#894](https://github.com/zen-sol/cellstream/issues/894): a new formula cannot use structured references (`Table1[Total]`) or cite another workbook (`InvalidValue`).
- [#888](https://github.com/zen-sol/cellstream/issues/888): the `Editor` does not give the values of the cells: read them with a `Reader` on the same file.

### By design

- [#68](https://github.com/zen-sol/cellstream/issues/68): in xls, past 56 colors, Excel 2007 and later show the exact color, but earlier versions and LibreOffice show the nearest palette color, which the Writer picks by RGB distance, not by a perceptual one.
- In xls, past 56 colors, a run of a Rich Text has the nearest palette color in every program, Excel included: the format has no exact color for runs.
- In ods, adjacent runs of a Rich Text with the same Font are read as one run, and accounting underlines of a run are written as plain ones (`InvalidValue` with `Strict`).
- Excel opens no ods with a password, not even with the right one and also when LibreOffice saved it; LibreOffice opens those that cellstream writes. An encrypted ods has no integrity check, and one changed on purpose may read as wrong data. The integrity check of an xlsx guards against accidental damage, not against a change made on purpose: without its `dataIntegrity` element the file opens unchecked.
- An xls is not written with a password, because its encryption is weak: write an xlsx.
- [#74](https://github.com/zen-sol/cellstream/issues/74): an empty String is written as an Empty Cell, so it reads back as Empty: Excel would keep it as a Cell that looks empty but for which `ISBLANK` is false.
- [#105](https://github.com/zen-sol/cellstream/issues/105): in xls, Analysis ToolPak functions (`EDATE`, `NETWORKDAYS`) give `InvalidValue` when written: an xls holds their name in the language of the Excel that saved it, so the File would suit only one language of Excel. In xlsx they are written.
- [#173](https://github.com/zen-sol/cellstream/issues/173): Formulas nested beyond 64 levels give `formula()` None.
- [#174](https://github.com/zen-sol/cellstream/issues/174): Formulas citing another Workbook give `formula()` None, and only their value is read: written back, Excel would recalculate them on opening and show `#REF!` instead of the value when the other file cannot be reached.
- [#214](https://github.com/zen-sol/cellstream/issues/214): in xlsx, a theme color with a positive tint can differ from Excel's by 1 or 2 per channel.
- [#220](https://github.com/zen-sol/cellstream/issues/220): in xls, phonetic data (`ExtRst`) split by a `Continue` are read like format runs, without a flag byte; not verified against Excel.
- [#289](https://github.com/zen-sol/cellstream/issues/289): in xls, Formulas in the BIFF4 Formula record (`0x0406`) are ignored, and their Cells read as Empty.
- [#306](https://github.com/zen-sol/cellstream/issues/306): in the 1900 Date System, serials of day 0 and day 60 stay Number even with a time and a date format.
- [#307](https://github.com/zen-sol/cellstream/issues/307): in xlsx, theme colors other than `srgbClr` and `sysClr` are read as absent.
- [#309](https://github.com/zen-sol/cellstream/issues/309): in xls, a `MulRk` or `MulBlank` without its final `colLast` silently loses its last entry.
- [#350](https://github.com/zen-sol/cellstream/issues/350), [#353](https://github.com/zen-sol/cellstream/issues/353): in ods, writing with `Approximate`, a Number Format with no data style equivalent loses its language or its color, or becomes `General`; reading, data styles with a quarter, a week of the year, an era or a boolean are not translated: a date becomes `m/d/yyyy`, the rest `General`.
- [#351](https://github.com/zen-sol/cellstream/issues/351): in ods, the `?` placeholder of a Number Format is written as `#`, and `_x` as a space.
- [#352](https://github.com/zen-sol/cellstream/issues/352): in ods, hair and dash-dot borders, and justified or distributed alignments, are approximated (`InvalidValue` with `Strict`).
- [#354](https://github.com/zen-sol/cellstream/issues/354): in ods, `ORG.OPENOFFICE.*` and `ORG.LIBREOFFICE.*` functions stay as written, and give `InvalidValue` when written to xls.
- [#356](https://github.com/zen-sol/cellstream/issues/356): in ods, Sheet names longer than 31 characters are written, though Excel accepts at most 31.
- [#387](https://github.com/zen-sol/cellstream/issues/387): in ods, `msoxl:` Formulas, written by Excel 2007 SP2, give `formula()` None.
- [#457](https://github.com/zen-sol/cellstream/issues/457): in ods, the text of a `<text:list>` in a cell is dropped.
- In ods, LibreOffice does not show the superscript or subscript of a whole Cell, not even in a file saved by Excel; Excel shows it.
- In ods, Excel opens a Date or DateTime before 1899-12-31 as `#N/A`, and shows 1899-12-31 as `00/01/1900`, though LibreOffice reads them: Excel has no dates before 1900.
- [#601](https://github.com/zen-sol/cellstream/issues/601): Sheet names are compared by the lowercase of each character, as in Excel except for rare letters: two names that differ only in the case of a Cherokee, Georgian or phonetic letter collide, though Excel accepts both; `Ε` and `ϵ`, and `Ι` and the iota U+1FBE, are accepted together, though Excel takes them for the same name.
- [#607](https://github.com/zen-sol/cellstream/issues/607): in xlsx and ods, a part whose UTF-8 name is only in the Info-ZIP Unicode Path extra field is not found.
