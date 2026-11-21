# Issue drafts

Issues found by the comment audit, written up to be filed on GitHub. File one with
`gh issue create --title "<first line>" --body-file <file>`, then delete the draft.

- [ServeDir reads each file into memory whole](001-serve-dir-streams-files.md)
- [ServeDir doesn't support range requests](002-serve-dir-range-requests.md)
- [ServeDir doesn't serve precompressed files](003-serve-dir-precompressed-files.md)
- [The router panics instead of answering 404 and 405](004-router-panics-instead-of-404-and-405.md)
- [`Router::at` scans every registered path](005-router-at-scans-every-path.md)
- [ServeDir panics for missing files, 304, 412 and invalid names](006-serve-dir-panics-on-every-outcome-but-a-file.md)
- [ServeDir's conditional requests compare times imprecisely](007-serve-dir-conditional-requests-compare-times-imprecisely.md)
