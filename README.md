# i18n-gate

Keep Chinese in the dictionary, not in your code.

## English

`i18n-gate` is a zero-dependency, read-only local CLI for auditing the internationalization hygiene of an open-source project. It does not execute the code it scans, does not call any API, does not use the network, and never edits a file. It only applies five text rules and reports findings.

Use it before publishing a repository or before handing a project to an agent: keep the public facade consistently English, keep `zh` and `en` dictionaries aligned, and keep Chinese strings inside the dictionary where they belong.

Works with metro-ui-skill, ai-reply-inbox, lowbar, undostack, unbuilt

### Requirements

- On macOS/Linux the binary has no extension.
- No third-party packages, no git access, no credentials.

### Build

```sh
cargo build --release
```

The binary is at `target/release/i18n-gate.exe` on Windows (no extension on macOS/Linux).

### Usage

```sh
i18n-gate <path>
i18n-gate --json <path>
i18n-gate --fix-hint <path>
i18n-gate --glossary
```

`PATH` can be a directory or a single file. It defaults to the current directory. The scanner skips `.git`, `node_modules`, `dist`, `build`, `target`, and `.undostack`.

### Five rules

| # | Rule ID | Severity | What it checks |
| --- | --- | --- | --- |
| 1 | `comment_chinese` | error | Chinese characters in `#`, `//`, `/* */`, or `<!-- -->` comments inside `.py`, `.rs`, `.js`, `.ts`, `.jsx`, `.tsx`, `.html`, `.css`, `.vue` files. |
| 2 | `dict_alignment` | error | `LANGS` / `I18N` / `MESSAGES` dictionary definitions: compares `zh` and `en` key sets and reports missing keys, extra keys, and empty values. |
| 3 | `facade_chinese` | error / warning | Chinese characters in filenames, the README main title, `Description` or `Topics` lines, and the LICENSE holder line are errors. Suspected pinyin-style names are warnings only. |
| 4 | `readme_bilingual` | warning | README.md must have the English section first, the Chinese description section after it, and Publishing metadata at the end. Missing sections or wrong order are warnings. |
| 5 | `glossary_term` | warning | Matches terms from the Chinese equivalent column of `GLOSSARY.md` inside the README Chinese description section and suggests the canonical English word. Read-only. |

### Output and exit codes

Default output is a plain list with `file`, `line`, `rule`, `severity`, `snippet`, and `hint`. Every non-ASCII character in the default output is escaped to `\uXXXX`, so a terminal never prints Chinese characters:

```text
file: src/app.js | line: 1 | rule: comment_chinese | severity: error | snippet: // \u8fd9\u662f\u4e00\u6761\u4e2d\u6587\u6ce8\u91ca | hint: Chinese characters found in a code comment.
```

`--json` prints a JSON array whose objects always contain exactly `file`, `line`, `rule`, `snippet`, `severity`, and `hint`. The `snippet` field preserves the original characters:

```sh
i18n-gate --json <path>
```

`--fix-hint` appends one actionable English fix instruction to every finding:

```sh
i18n-gate --fix-hint <path>
```

`--glossary` prints only the term suggestion table with `\uXXXX` escaped Chinese equivalents and exits 0:

```sh
i18n-gate --glossary
```

| Exit code | Meaning |
| --- | --- |
| `0` | No errors, clean scan, warnings only, or `--glossary`. |
| `1` | At least one `error` finding. |
| `2` | Invalid arguments, unknown flag, or missing PATH; prints English usage. |

### Where Chinese is allowed

Chinese characters are permitted in exactly four places:

1. The README Chinese description section, placed after the English section and before Publishing metadata.
2. The Chinese equivalent column of `GLOSSARY.md`.
3. The `zh` block of a locale dictionary.
4. Deliberately failing fixtures under `tests/`.

Everywhere else, including filenames, code comments, metadata lines, and CLI output, stays English ASCII.

### Agent integration

Paste this into a pre-commit hook or an agent lifecycle hook to block changes with errors:

```sh
#!/bin/sh
set -e
i18n-gate --fix-hint .
```

To consume structured findings in an agent script:

```sh
i18n-gate --json --fix-hint . > i18n-report.json || true
```

The `hint` and `--fix-hint` strings are always English, so an agent can append them directly to a review comment without emitting unescaped Chinese into logs.

## 中文说明

本工具用于开源项目国际化自查：把中文留在字典里，不要让中文混入代码注释和项目门面。它只读取文本，不执行被测代码，不联网，也不会修改任何文件。

运行方式很简单：在项目根目录执行 `i18n-gate <path>`，终端会输出逐条清单，其中命中的中文片段会以 `\uXXXX` 形式转义显示；加上 `--json` 可得到原样保留片段的结构化结果，加上 `--fix-hint` 可得到英文修正建议；单独运行 `--glossary` 只打印术语建议表。

五条规则分别覆盖注释中文越界、字典键对齐、门面中文、README 双语结构顺序，以及术语表对照建议。存在错误时退出码为 1，只有警告或完全干净时退出码为 0，参数错误时退出码为 2 并打印英文用法。

中文只允许出现在本段说明、术语表的中文对照列、字典的 zh 块，以及 tests 目录下的故意失败样本中。例如收件箱应写作 Inbox，退出码应写作 Exit code，预演应写作 Dry-run，字典应写作 Dictionary，术语表应写作 Glossary。发布前先跑一遍检查，再套用 templates 目录中的模板。

## Publishing metadata

Repo name: i18n-gate
Description: A zero-dependency CLI plus glossary and README template that keeps Chinese out of code comments and keeps zh/en dictionaries aligned.
Topics: cli, i18n, agent-skills, open-source, static-analysis, no-dependencies
Visibility: public
Repository: https://github.com/caodax/i18n-gate
