# The web

## Research

1. Search (`web_search`) with two or three phrasings; prefer primary sources: official docs,
   standards, the project's own repository, papers.
2. Read the pages (`fetch`) before relying on them. Snippets are not sources.
3. Note the date of what you read; versions and prices change.
4. Answer with the source next to each claim, as links. Say where sources disagree.

## Static pages and files

- `fetch` returns pages as Markdown. Use it for docs, issues and raw files.
- Downloads: `curl -fL --retry 3 -o name URL`; check the size and type (`file name`) afterwards,
  and the checksum when the publisher gives one.

## Pages that need JavaScript, clicks or a login

Use `browser` (see `desktop.md`). Sign-ins come from the user's saved logins (`browser login`); never
ask the user to paste a password into the chat.

## Scraping

- Check the site's terms and `robots.txt`; prefer an official API or export.
- Be gentle: one request at a time, a delay between pages, a clear stop condition.
- Parse HTML with a parser (`BeautifulSoup(html, "html.parser")`, `selectolax`), not regexes.
- Save raw pages first, then parse from disk, so a parser bug does not mean fetching again.

## HTTP APIs

- Read keys from the environment (`os.environ["API_KEY"]`); never write them into files.
- Handle pagination until the API says there is no next page; respect `Retry-After`.
- Log the status and a short body on failure. Start with one request, check it, then loop.
- Prefer the standard library (`urllib.request`) or what the project uses (`requests`, `httpx`).
