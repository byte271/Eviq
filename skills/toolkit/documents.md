# Documents

## Read

| Format | First choice | Fallback |
|---|---|---|
| PDF text | `pdftotext -layout in.pdf -` (poppler) | `pypdf`: `PdfReader(p).pages[i].extract_text()` |
| PDF tables | `pdfplumber`: `page.extract_tables()` | `camelot`, or `pdftotext -layout` and parse columns |
| Scanned PDF | `ocrmypdf in.pdf out.pdf` then read text | `pdftoppm -png` + `tesseract page.png -` |
| Word (.docx) | `pandoc in.docx -t markdown` | `python-docx`: paragraphs and `doc.tables` |
| Excel (.xlsx) | `pandas.read_excel(p, sheet_name=None)` | `openpyxl.load_workbook(p, data_only=True)` |
| PowerPoint | `python-pptx`: text of each `shape.text_frame` | `libreoffice --headless --convert-to pdf` |
| Old formats (.doc, .xls, .ppt) | `libreoffice --headless --convert-to docx|xlsx|pptx` first | |

Check page counts and spot-read the middle and the end, not just page one.

## Write

- **PDF**: write Markdown or HTML, then `pandoc in.md -o out.pdf` (needs a LaTeX engine) or
  `weasyprint in.html out.pdf`. `reportlab` for precise layouts.
- **Word**: `pandoc in.md -o out.docx`, with `--reference-doc=style.docx` for house styles;
  `python-docx` for edits to an existing file (keeps its styles).
- **Excel**: `openpyxl`. Write real formulas (`ws["C2"] = "=A2*B2"`), set number formats, freeze the
  header row, size columns. `pandas.DataFrame.to_excel` for plain tables.
- **PowerPoint**: `python-pptx`. Start from the user's template when there is one; one idea per
  slide; titles as sentences.

## Edit

- PDF pages: `qpdf --empty --pages a.pdf b.pdf -- out.pdf` (merge), `qpdf in.pdf --pages . 1-3 -- out.pdf`
  (split); `pypdf` to rotate, watermark or fill forms (`writer.update_page_form_field_values`).
- Keep a Word file's formatting by editing runs, not by rewriting paragraphs.
- Spreadsheets: load with `openpyxl` (not pandas) when formulas and formatting must survive.

## Check

Re-open what you wrote: `pdftotext out.pdf - | head`, `pdfinfo out.pdf`, read the .xlsx back with
`openpyxl` and recalculate expected totals, or render pages to PNG (`pdftoppm -png -r 60`) and look.
