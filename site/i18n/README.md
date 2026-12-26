# site/i18n：网站的翻译

网站的英文是源语言，写在 `site/src/`；每种别的语言都是译文，放在这里。机制照搬 RNL 的网站（`https://github.com/rich-netlist/rnl`，MIT 许可证），细节见 [`../README.md`](../README.md) 的“改文字”与“翻译机制”两节。

| 文件 | 内容 |
| --- | --- |
| `languages.json` | 语言登记表：代码、本名、简称、`html_lang`、浏览器语言匹配、系统字体、菜单收起的宽度、`status`，以及英文的共用消息 |
| `<语言>/site/<src 下的路径>.json` | 一个源文件的目录，例如 `zh/site/index.html.json`、`zh/site/assets/site.js.json`、`zh/site/timeline.json.json` |
| `<语言>/site/messages.json` | 共用消息的译文，按消息名对照，例如 `{"intro": "首页"}` |

目录的格式：键是英文原文（连续空白算一个空格；写了上下文的是 `上下文|英文`），值是译文，`null` 是还没译（显示英文），`""` 是有意留空。

看进度：

```powershell
python site/build.py --status
```

每种语言、每个源文件一行，如 `index.html 96/96`；`missing` 是没有译文的英文，`stale` 是目录里已经对不上任何英文的旧键（多半是英文改过了）。缺译与过时只报告，不让构建失败。

加一种语言：

1. 在 `languages.json` 的 `languages` 里加一条，例如 `{"code": "ja", "name": "日本語", "short": "日本語", "html_lang": "ja", "matches": ["ja"], "names": {"en": "Japanese"}, "nav_breakpoint": 760}`，字体不写就用英文的；先不写 `status`。
2. 在 `ja/site/` 下按需建目录，不必一次列全；共用消息写进 `ja/site/messages.json`。
3. `python site/build.py --incubating` 构建预览：未发布的语言只出现在它自己页面的语言菜单里。一页译出不到 80% 时整页显示英文，并有英文提示。
4. 译够了，把 `status` 改成 `"published"`：各页的语言菜单都列出它，根页也按浏览器语言把读者带过去。由 AI 译出、尚未经母语者审过的，加 `"ai_translated": true`，每页顶栏下会说明。
