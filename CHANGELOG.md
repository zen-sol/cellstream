# Changelog

All notable changes to this project are documented in this file.

## [0.3.0] - 2026-12-28

### Features

- *(xls)* Array constants are written in Formulas (#122) (#827 11.1b)
- *(xls)* The calls of a reference are read as Excel shows them (#818) (#827 11.1c)
- *(formula)* The optional parameters of LAMBDA are read and written as [b] (#616) (#827 11.1e)
- *(formula)* The errors of a Formula say why and where it was refused (#114) (#827 11.1f)
- *(ods)* The Error Values of a localized LibreOffice are read as such (#800) (#827 11.2b)
- *(xlsx,xls)* Number Formats with [DBNum1] to [DBNum4] are written (#810) (#827 11.2c)
- *(xls)* The localized Analysis ToolPak names read in English (#241) (#827 11.2a)
- *(xlsx,ods)* The compression level is an option, 5 by default (#833) (#827 11.5g)
- *(style)* Number Formats that Excel opens are written as given, and dates in Italian codes are refused (#183) (#67) (#827 11.3a)
- *(style)* Indents and diagonal borders read and write in xlsx, xls and ods (#40) (#827 11.3b)
- The default column width of a Sheet reads and writes in xlsx, xls and ods (#175) (#827 11.3d)
- *(xls)* The Writer writes XFExt and XFCRC, so colours beyond the 56th and indents above 15 are exact (#812) (#827 11.3e)
- The Normal font is an option of the Writer, and column widths follow the digits of the one of the file, as in Excel (#39) (#827 11.3c)
- *(properties)* Custom document properties read and write in xlsx, xls and ods (#47) (#827 11.4a)
- *(properties)* Category, manager, company and status read and write in xlsx, xls and ods (#48) (#827 11.4b)
- *(csv)* Type Inference reads local dates and thousands, with the order and the separators declared (#323) (#827 11.4c)
- *(php)* Without() sets properties of a Style, Font, Borders or Border back to null (#469) (#827 11.4d)
- [**breaking**] A StyleId of another Reader or Writer is a Usage error, no longer the wrong Style (#55) (#827 11.4e)
- *(xlsx)* Xlsx Strict is read (#51) (#827 11.6a)
- Convert_path converts a Workbook to another File Format in one call (#473) (#827 11.7b)
- A conversion goes on past refused Error Values, defined names, unknown functions, Sheets left out and a refused Normal font (#473) (#827 11.7c)
- A conversion copies the calls of functions newer than the table, marked _xlfn. (#473) (#827 11.7c)
- The Writers of xlsx, xls and ods write the visibility of a Sheet, and a conversion keeps it (#473) (#827 11.7a)
- Ods has COM.MICROSOFT. where xlsx has _xlfn. for a function newer than the table, written and read (#473) (#827 11.7c)
- A Reader counts what it does not read, and a conversion reports it (#835) (#827 11.7f)
- *(php)* CellStream\convert converts a Workbook to another File Format in one call (#473) (#827 11.7d)
- A Rich Text, runs of a string with their own Font, is the value of a Cell to write and comes with a Cell read (#35) (#827 11.9b)
- *(style)* Superscript and subscript are Font::script, read and written in xlsx, xls and ods (#35) (#827 11.9a)
- *(xlsx)* The runs of a Rich Text are read and written in xlsx (#35) (#827 11.9c)
- *(xls,ods)* The runs of a Rich Text are read and written in xls and ods (#35) (#827 11.9d)
- A conversion copies the runs of a Rich Text (#35) (#827 11.9e)
- A Workbook says which Sheet is active, read and written (#831) (#827 11.12a)
- The frozen panes of a Sheet are read and written (#832) (#827 11.12b)
- The page orientation of a Sheet is read and written (#832) (#827 11.12d)
- A Workbook takes a password to read and to write, and a wrong one is told apart from a missing one (#32) (#827 11.8a)
- The temporary files of a Workbook with a password are encrypted (#32) (#827 11.8g)
- *(xls)* An encrypted xls is read with its password (#32) (#827 11.8c)
- *(xlsx)* An encrypted xlsx is read with its password (#32) (#827 11.8b)
- *(ods)* An encrypted ods is read with its password (#32) (#827 11.8d)
- *(xlsx)* An xlsx is written encrypted with a password, as Excel does (#32) (#827 11.8e)
- *(ods)* An ods is written encrypted with a password, and an xls with one says why it cannot be (#32) (#827 11.8f)
- *(convert)* An encrypted file converts to one with a password, or in clear only on purpose (#32) (#827 11.8h)
- *(export)* A Sheet is exported to JSON, one row at a time (#645) (#827 11.10a)
- *(export)* Every worksheet is exported to JSON, with the Formulas beside the Values (#645) (#827 11.10g)
- *(export)* A Sheet is exported to JSON Lines and to TSV, the Values only (#645) (#827 11.10b)
- *(export)* A Sheet is exported to XML, with the Formulas beside the Values (#645) (#827 11.10c)
- *(export)* A Sheet is exported to a table of Markdown, the Values only (#645) (#827 11.10d)
- *(export)* A Sheet is exported to the INSERTs of MySQL, PostgreSQL or SQLite, the Values only (#645) (#827 11.10e)
- *(php)* CellStream\Export exports a Sheet to JSON, JSON Lines, TSV, Markdown, XML or SQL, and LossReason has Character (#645) (#827 11.10f)
- *(export)* Escape_formulas protects a TSV from formula injection, with the rule of the csv (#645) (#827 11.10h) (#868)

### Bug Fixes

- *(formula)* Xlsx refuses a number of arguments with which Excel does not open the File (#113) (#827 11.1a)
- *(formula)* Ods refuses a number of arguments with which Excel drops the Formula (#113) (#827 11.1a)
- *(formula)* Ods refuses 255 arguments of MODE, STDEV, STDEVP, VAR and VARP (#113) (#827 11.1a R1)
- *(formula)* A ; between parentheses in an ods is a union (#799) (#827 11.1d R1)
- *(formula)* A parameter cannot start with xlop., and xlop.b reads as [b] (#616) (#827 11.1e R1)
- *(ralph)* The loop opens no window and stays within 12 GB (#840)
- *(style)* A Number Format with a bare / in a text section is refused, since Excel does not open the file (#183) (#827 11.3a)
- *(ods)* Meta.xml is always written, as PhpSpreadsheet refuses an ods without it (#850) (#827 11.4g)
- *(ods)* A Value that is not a String has a <text:p/>, as PhpSpreadsheet skips a Cell without one (#850) (#827 11.4g)
- *(ralph)* The strong model is chosen by the box of the session alone (#859)
- [**breaking**] A Sheet name that is empty, already used or has a character Excel refuses is an InvalidValue, and a string that is not UTF-8 names its Sheet and Cell (#834) (#827 11.12c)
- *(ods)* A recalculated criterion keeps * and ? as wildcards (#856) (#827 11.13a)
- *(php)* The child of pcntl_fork ends without the warning of a Writer not closed (#845) (#827 11.13b)
- *(xls)* A conversion to xls leaves out the Cells with a Style only past its grid, instead of failing (#827 11.11 R1)
- *(csv)* A conversion to csv leaves out the Cells with a Style only, instead of writing empty fields and rows (#827 11.11 R2)
- *(export)* A header with a time has the text of a csv, with a space and not the T of ISO 8601 (#827 11.11 R3)
- *(convert)* A strict conversion or export of a Workbook of charts only fails with Usage, not InvalidValue (#827 11.11 R4)
- *(export)* A TSV that would start with U+FEFF counts a Character loss, and the spec says an empty string becomes Empty without one (#827 11.11 R6)
- *(ods)* An encryption that mixes the two forms of §9.5 is Encrypted with the reason, so a whole package is never read without its tag (#827 11.11 R9)
- *(convert)* The part of the Normal font that the caller does not give comes from the source (#827 11.11 R5)
- *(deflate)* A panic of the compression thread goes on in the caller and an error of the compressor keeps its text (#827 11.11 R13)
- *(memory)* A Conversion and an Export count with Charge the buffers they grow, U+FFFD in a name included (#827 11.11 R14)
- *(memory)* The growing buffers of the Readers and of the ods Writer are counted with Charge (#827 11.11 R15)
- *(memory)* EncryptionInfo is not preallocated from its size in the directory, and the key of a temporary file comes from encryption::random (#827 11.11 R16)
- *(ods)* The frozen panes of a Sheet are those of its exact name, the one equal regardless of case only without it (#827 11.11 R17)
- *(properties)* A custom property name with a null character is InvalidValue in create, in xls too (#827 11.11 R18)
- The dates of Strict follow workbook@conformance, and the colour of an ods text style wins over an inherited use-window-font-color (#827 11.11 R35)
- An xlsx refuses the 109 macro functions that Excel does not open, with any number of arguments (#827 11.11 R37)
- In ods a custom property of type boolean with the value 1 reads as Yes, as in Excel (#827 11.11 R38)
- An ods refuses the 109 macro functions too, whose Formula Excel drops (#827 11.11 R40)

### Performance

- *(test)* Tests and CI with less memory, disk and time (#838) (#839)
- *(ods,xlsx)* The attributes of a Cell are read in one walk (#783) (#827 11.5a)
- *(xlsx,xls)* The strings spilled to disk are read back through a buffer (#551) (#827 11.5b)
- *(xls)* Numbers and empty Cells are written in RK, MulRk and MulBlank records (#66) (#827 11.5d)
- *(csv)* A csv is read back while written only in the encodings that replace characters (#684) (#827 11.5e)
- *(xlsx,ods)* The compression runs on a thread of its own (#563) (#827 11.5f)
- *(ods)* The <text:p/> beside each Value costs no more in reading and writing (#852) (#827 11.5h) (#857)
- *(xls)* A write allocates less for each new string (#861) (#876)
- *(build)* The extension is built with fat LTO, for less resident code and the same or a better speed (#877) (#878)

## [0.2.0] - 2026-12-24

### Features

- *(xls)* The spaces and line breaks of a Formula read from xls are kept, as Excel shows them (#233) (#792 10.8b)
- *(xls)* The spaces and line breaks of a Formula are written to xls, as Excel writes them (#99) (#792 10.8c)
- *(formula)* A Cell to write takes the kind and the range of an array Formula (#176) (#792 10.7b)
- *(formula)* The xlsx Writer writes array Formulas, a dynamic one with its metadata (#176) (#792 10.7d)
- *(formula)* The xls and ods Writers write array Formulas (#176) (#792 10.7e)
- *(formula)* The Readers give the kind and the range of an array Formula (#176) (#792 10.7c)
- *(formula)* No Formula, array or merged range shares a Cell with an array Formula (#176) (#792 10.7f)
- *(ods)* With Approximate, a Number Format ods cannot hold loses its language or colour, or becomes General (#350) (#792 10.5b)
- *(ods)* A date or time style that cannot be read stays one, never General, and add_style of xls and xlsx refuses a condition Excel cannot hold (#353) (#792 10.5c)
- *(xls)* Read the theme of the Theme record, the colours that XFExt names (#222) (#792 10.6a)
- *(xls)* Read the exact colours of XFExt, with the theme of the Theme record; a colour read from an xls can now be outside the palette (#222) (#792 10.6b)
- *(style)* Accounting underlines read and write as Underline::SingleAccounting and Underline::DoubleAccounting, in ods as single and double (#193) (#792 10.6c)

### Bug Fixes

- Sheet names are compared by the lowercase of each character, as in Excel (#601) (#792 10.4b)
- *(xlsx)* A <mergeCells> before <sheetData> gives its merged ranges too (#308) (#792 10.4c)
- On Unix a replaced file keeps its permission bits (#57) (#792 10.4a)
- *(xlsx)* An encrypted xlsx whose FAT is longer than the file gives Encrypted (#274) (#792 10.3c)
- *(xls)* Cells out of order or repeated, and column widths after the data, are read instead of giving Corrupt (#273) (#792 10.3d)
- *(ods)* A date or a Duration whose Number Format is of another type keeps that format in Excel (#435) (#792 10.2b)
- *(ods)* A negative Duration is written in days, which Excel reads instead of giving #VALUE! (#433) (#792 10.2c)
- *(ods)* Borders are written with widths that LibreOffice does not read as hairlines, and a hairline reads back as Hair (#416) (#792 10.2d)
- *(ods)* A hidden column is written without a width, since the ODF schema refuses 0cm (#531) (#792 10.2e)
- *(ods)* An Error Value constant saved by Excel reads back without a Formula (#355) (#792 10.2f)
- *(formula)* A Formula that xlsx or ods would write longer than 8,192 characters is refused with LimitExceeded, instead of giving a File Excel does not open (#807) (#792 10.10) (#814)
- *(ods)* In repeated rows and Cells each copy of an array Formula has its own range, and a copy inside the range of one before it gives its Value only, so what is read writes back (#176) (#792 10.9 R2)
- *(ods)* An Error Value in the range of an array Formula is written without a table:formula of its own (#176) (#792 10.9 R1)
- *(ods)* A Formula of 8,192 characters, which Excel drops from an ods, is refused (#792 10.9 R16)
- *(xls)* XFExt does not change the font colour of the Font of Normal, as in Excel (#792 10.9 R17)
- *(formula)* A Formula with parentheses nested on the right of its operators no longer takes its memory once for each level, in every Reader and Writer (#821) (#823)

### Performance

- *(reader)* The attributes of array Formulas and of the Metadata part are searched only in the Cells that can have them (#824)

## [0.1.2] - 2026-12-23

### Bug Fixes

- *(xlsx)* A Workbook with LET or LAMBDA opens in current Excel (#790) (#792 10.1c)
- *(ods)* A boolean in a constant array is TRUE, not the call TRUE() (#615) (#792 10.1a)
- *(formula)* The intersection binds tighter than the union, as in Excel (#366) (#792 10.1b)
- *(ods)* A quoted name that is no name of Excel gives no Formula (#768) (#792 10.1d)
- *(xls)* A function with more or fewer arguments than it takes gives no Formula (#659) (#792 10.1f)

### Features

- *(formula)* An immediate call such as LAMBDA(x,x+1)(1) reads and writes in xlsx (#203) (#792 10.1e)
- *(formula)* An immediate call of what a name gives, such as f(1)(2), reads and writes in xlsx (#793) (#792 10.1h)

## [0.1.1] - 2026-12-22

### Bug Fixes

- *(php)* The musl binaries load without libgcc_s, as in the php:*-alpine images on arm64 (#757 24.20a) (#789)

## [0.1.0] - 2026-12-22

Initial release.

- Streaming read and write of csv, xls (BIFF8), xlsx and ods, behind one API, with a Memory Budget instead of memory that grows with the file.
- Formulas with their cached result, translated between the dialects of Excel and OpenFormula; Styles and Number Formats; merged cells; column widths; document properties; several sheets per workbook.
- A Core in Rust (`cellstream` on crates.io) and a native PHP extension (`cellstream/cellstream`, installed with PIE).

See the [README](https://github.com/zen-sol/cellstream#readme) for installation, platforms, performance and the known limitations.
