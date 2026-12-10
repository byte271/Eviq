---
name: toolkit
description: >-
  How to handle non-code artifacts and domains: documents (PDF, Word, Excel, PowerPoint), data
  and charts, images, audio and video, web research and scraping, scripts and automation, system
  administration, databases, and working in the browser or on the desktop. Load it for those tasks,
  not for ordinary software builds, tests or debugging merely because they use the shell or downloads.
---
# Toolkit

Load the guide for the task with `skill` and `file`, for example
`{"name": "toolkit", "file": "documents.md"}`.

| Task | Guide |
|---|---|
| PDF, Word, Excel, PowerPoint, Markdown, converting between them | `documents.md` |
| CSV, JSON, spreadsheets as data, statistics, charts | `data.md` |
| Images, audio, video, screenshots, OCR | `media.md` |
| Research, citing sources, scraping, HTTP APIs, downloads | `web.md` |
| Shell and Python scripts, batch file work, scheduling | `automation.md` |
| Processes, disks, networks, services, logs, permissions | `system.md` |
| SQLite, Postgres, MySQL, migrations, backups | `databases.md` |
| Using `browser` and `computer` well | `desktop.md` |

## Rules for every task

1. **Check before you use.** See what is installed (`command -v pdftotext`, `python3 -c "import pandas"`)
   and prefer what is there. The standard library and tools that ship with the OS come first.
2. **Ask before installing.** If a package is missing, say which and why, and let the user decide.
   Suggest a project-local install (a virtualenv, `npx`) over a global one.
3. **Never touch the originals.** Write results to new files, next to the input or in the workspace.
   Delete or overwrite only what the user named.
4. **Check the output yourself.** Open, read back, count or render what you produced before saying it
   is done. A file that exists is not a file that is right.
5. **Work in a script for anything repeated.** Save it in the workspace, run it, and keep it, so the
   user can run it again.
6. **Say what you could not do.** Name the step, the error and what would unblock it.
