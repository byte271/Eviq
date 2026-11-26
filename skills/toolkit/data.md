# Data

## Load

- CSV: `pandas.read_csv(p)`; check `df.shape`, `df.dtypes`, `df.head()`, and `df.isna().sum()` first.
  Pass `dtype=str` for IDs and ZIP codes so leading zeros survive.
- Large files (over ~1 GB) or SQL questions over files: `duckdb` —
  `duckdb -c "SELECT ... FROM 'data/*.parquet'"` reads CSV, Parquet and JSON directly.
- JSON lines: `pandas.read_json(p, lines=True)`; nested JSON: `pandas.json_normalize`.
- Quick look without Python: `head`, `wc -l`, `column -s, -t`, `jq` for JSON.

## Clean

- Decide what a bad row is, count them, and report the count; never drop rows silently.
- Normalize before joining: trim strings, one case, parsed dates (`pd.to_datetime(..., utc=True)`).
- After a join, compare row counts with the inputs to catch duplicated keys.

## Compute

- Money: `decimal.Decimal`, never floats. Percentages: say what the denominator is.
- Statistics: `pandas` describe/groupby; `scipy.stats` for tests. Report sample sizes with results.
- Dates: store UTC, convert for display; say which time zone a report uses.

## Charts

- `matplotlib` (headless: `import matplotlib; matplotlib.use("Agg")`), save PNG at `dpi=150`.
- One message per chart, a title that states it, labeled axes with units, no 3D, no pie charts for
  more than four parts. Start bar axes at zero.
- Open the PNG you wrote (read it as an image) before presenting it.

## Deliver

Write results to a new file (`results.csv`, `report.md`), state the row counts in and out, and show
the first rows. Keep the script that produced them in the workspace.
