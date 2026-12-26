"""Zero-dependency pure-Python Markdown + lightweight math renderer for Laylark 0.2 spec chapters.

Renders the 31 official Markdown files in docs/spec/ into semantic HTML suitable for the static
spec reader (dist/spec/) with no external libraries or MathJax CDN.
"""
from __future__ import annotations

import ast
import html
import io
import os
import re
import tokenize

# ---- Public-facing sanitizer (shared truth for dist/spec/ and public repo export) -------
# Never edits docs/spec/ sources; transforms Markdown text into clean public Markdown while
# preserving fenced code blocks (including Appendix I.2 BaseTech prelude, MD5 7095291b...)
# byte-for-byte.

_TRACE_CODE = (
    r"(?:`?(?:I[1-5]-\d+|B\d+-\d+|R\d+-\d+|P-\d+(?:\.\d+)?|P0-\d+|G\d+|L\d+(?:-\d+)?|"
    r"A\d+|U1[ab]|W\d+[ab]|N[45]|D\d+[a-z_]*|K\d+)`?)"
)
_RP_GP = r"(?:[RG]\s+P\d+|[RG]\s*缺失清单[^；（）|]*)"
_PILOT_EXP = (
    r"(?:E[1-6]R?\s*(?:§[\d.]+(?:[、，,]\s*§[\d.]+)*(?:\s*(?:Ch\.\d+|第\s*[\d–—、]+\s*条))?|"
    r"第\s*[\d–—、]+\s*节(?:[、，,]\s*第\s*[\d–—、]+\s*节)*|"
    r"K\d+|B\d+|"
    r"`?(?:U1[ab]|W\d+[ab]|N[45]|D\d+[a-z_]*|P\d+[a-z]*|K\d+|C\d+)`?(?:[、，,/]\s*`?(?:U1[ab]|W\d+[ab]|N[45]|D\d+[a-z_]*|P\d+[a-z]*|K\d+|C\d+)`?)*)"
    r"|E[1-6]R?(?:–E[1-7])?)"
)
_TRACE_PART_RE = re.compile(
    r"^\s*(?:"
    r"(?:依据：|决定文件|决定记录|评审|复核|\u4e3b\u7ba1(?:\u88c1\u5b9a)?|作者(?:\s*\d{4}-\d{2}-\d{2})?|"
    r"开源工艺(?:缺口|第[一二三四五六七八九十]+轮\u88c1\u5b9a)|V1\s*缺口|原型\s*(?:SPEC-ISSUES|M\d+|读法)|"
    r"工程协调收窄|大纲|原则\s*(?:2\.\d+|第\s*\d+\s*节)|含\s*R\s+P\d+|堵住\s*R\s+P\d+|"
    r"取代\s*§9|依作者决定\s*§9|按决定\s*§9|定论|详细论证与作者确认项见|此前汇总核查|"
    r"第\s*20\s*章\s*20\.4\s*所列此前未编号|E\d+\s*噪声教训|固化原例)"
    r".*"
    r"|§9(?:\.\d+|\s+A\d+).*"
    r"|" + _RP_GP + r"(?:[、，,\s/]+(?:" + _RP_GP + r"|" + _TRACE_CODE + r"))*"
    r"|" + _PILOT_EXP + r"(?:[、，,\s/]+(?:" + _PILOT_EXP + r"|" + _TRACE_CODE + r"|N2))*"
    r"|(?:参见|见|详见|依|按)\s*" + _TRACE_CODE + r"(?:[、，,\s/]+" + _TRACE_CODE + r")*"
    r"|" + _TRACE_CODE + r"(?:[、，,\s/]+" + _TRACE_CODE + r")*"
    r"|`?SYMMETRY`?：开源工艺缺口.*"
    r"|外部结构：原型读法.*"
    r")\s*$"
)
_TRAILING_TRACE_COMMA_RE = re.compile(
    r"[，,]\s*(?:"
    r"(?:决定文件|决定记录|评审|复核|\u4e3b\u7ba1(?:\u88c1\u5b9a)?|作者\s*\d{4}|开源工艺(?:缺口|第[一二三四五六七八九十]+轮\u88c1\u5b9a)|"
    r"V1\s*缺口|原型\s*(?:M\d+|读法)|原则\s*(?:2\.\d+|第\s*\d+\s*节)|大纲(?:第|附录)|"
    r"取代\s*§9|依作者决定\s*§9|按决定\s*§9)[^；（）]*"
    r"|§9(?:\.\d+|\s+A\d+)[^；（）]*"
    r"|" + _RP_GP + r"[^；（）]*"
    r"|" + _PILOT_EXP + r"[^；（）]*"
    r"|(?:参见|见|详见|依|按)\s*" + _TRACE_CODE + r"(?:[、，,\s/]+" + _TRACE_CODE + r")*"
    r"|" + _TRACE_CODE + r"(?:[、，,\s/]+" + _TRACE_CODE + r")*"
    r")\s*$"
)
_INLINE_SECTION_TRACE_RE = re.compile(r"已按\s*§9\.\d+\s*第\s*\d+\s*条")


def _clean_paren(m: re.Match) -> str:
    inner = m.group(1)
    inner = re.sub(r"［补定义］\s*", "", inner)
    # Handle specific fluent inner rewrites before clause splitting
    inner = re.sub(r"消除\s*B\d+-\d+\s*的跨实现分歧", "避免跨实现分歧", inner)
    inner = re.sub(r"回应\s*G\s+P\d+\s*与\s*", "", inner)
    inner = re.sub(r"依\s*`?I[1-5]-\d+`?\s*", "", inner)
    inner = re.sub(r"\s*及\s*`?I[1-5]-\d+`?", "", inner)
    inner = re.sub(r"旧\s*R\d+-\d+\s*", "", inner)
    inner = re.sub(r"(?:R\d+-\d+\s*/\s*)?P-\d+：\s*", "", inner)
    inner = re.sub(r"R\d+-\d+：\s*", "", inner)
    inner = re.sub(r"原则\s*2\.\d+\s*必列差别", "", inner)
    inner = re.sub(r"原则\s*2\.\d+\s*维持只向下方向", "维持只向下方向", inner)
    inner = re.sub(r"如\s*E[1-6]R?\s*`?(?:U1[ab]|K\d+)`?", "", inner)
    inner = re.sub(r"E3\s*`K\d+`[、，,]\s*E6R\s*`C\d+`\s*陷阱", "", inner)
    inner = re.sub(r"消除\s*E6R\s*Q\d+\s*`D11_same`\s*误报", "避免工艺专用规则误报", inner)
    inner = re.sub(r"按大纲第\s*\d+\s*节第\s*\d+\s*条[，,]\s*", "", inner)
    inner = re.sub(r"E6R\s*`?(?:W\d+[ab]|U1[ab]|N[45])`?(?:/`?(?:W\d+[ab]|U1[ab]|N[45])`?)*\s*证实", "实测证实", inner)
    inner = re.sub(r"维护原则\s*2\.\d+", "维护", inner)
    inner = re.sub(r"严格执行原则\s*2\.\d+", "严格遵循", inner)
    inner = re.sub(r"按\s*§9\.\d+\s*第\s*[\d、–—]+\s*条与\s*(第\s*\d+\s*章[^；（）]*)", r"按\1", inner)
    inner = re.sub(r"及\s*§9\.\d+\s*第\s*[\d、–—]+\s*条", "", inner)
    inner = re.sub(r"按决定\s*§9\.\d+\s*第\s*[\d、–—]+\s*条与\s*", "按 ", inner)
    inner = re.sub(r"取代\s*§9\.\d+\s*第\s*[\d、–—]+\s*条[“\"][^”\"]*[”\"]", "", inner)
    inner = re.sub(r"依作者决定\s*§9\.\d+\s*与原则第\s*\d+\s*节[，,]\s*", "", inner)
    inner = re.sub(r"实测\s*E6R\s*第\s*\d+\s*节", "", inner)
    inner = re.sub(r"（?E6R\s*§[\d.]+\s*Ch\.\d+[，,]\s*", "", inner)
    inner = re.sub(r"[，,]\s*E3\s*§[\d.]+\s*[，,]\s*", "，", inner)
    inner = re.sub(r"原则第\s*\d+\s*节“复用试生成”不进\s*0\.1", "“复用试生成”不纳入 0.1", inner)
    inner = re.sub(r"^\s*外部结构：原型读法\s*P-\d+\s*第\s*\d+\s*条\s*$", "", inner)

    parts = re.split(r"；", inner)
    kept: list[str] = []
    for p in parts:
        p = p.strip()
        if not p or _TRACE_PART_RE.match(p):
            continue
        while True:
            new_p = _TRAILING_TRACE_COMMA_RE.sub("", p).strip()
            if new_p == p:
                break
            p = new_p
        p = re.sub(r"^(?:决定文件\s*)?" + _TRACE_CODE + r"[、\s`A-Za-z0-9-]*[，,]\s*", "", p)
        p = re.sub(r"^(?:E6R?\s*§[\d.]+\s*Ch\.\d+|E6R?\s*第\s*\d+\s*节)[，,]\s*", "", p)
        p = _INLINE_SECTION_TRACE_RE.sub("已", p)
        p = re.sub(r"^[，,、\s]+|[，,、\s]+$", "", p)
        if p and not _TRACE_PART_RE.match(p):
            kept.append(p)
    if not kept:
        return ""
    return "（" + "；".join(kept) + "）"


def _clean_prose_traces(s: str) -> str:
    """Clean residual internal traceability references that appear outside brackets/parentheses."""
    # Table-cell rationale cleanup (e.g. Ch. 10: "| §9.8 第 3 条；复核 R1-15（KLayout ...） |")
    s = re.sub(r"(\|\s*)§9\.\d+\s*第\s*[\d、–—]+\s*条；\s*复核\s*R\d+-\d+（([^（）]+)）", r"\1\2", s)
    s = re.sub(r"(\|\s*)决定文件\s*[^；|]+；\s*", r"\1", s)
    s = re.sub(r"按决定\s*§9\.\d+\s*第\s*[\d、–—]+\s*条与\s*", "按 ", s)

    # Inline §9.* phrases in running prose
    s = re.sub(r"按照\s*§9\.\d+\s*第\s*[\d、–—]+\s*条[、，,]?\s*§9\.\d+\s*与\s*§9\.\d+\s*第\s*[\d、–—]+\s*条[，,]\s*", "", s)
    s = re.sub(r"按\s*§9\.\d+\s*第\s*[\d、–—]+\s*条予以保留", "予以保留", s)
    s = re.sub(r"沿用第\s*3\s*章\s*3\.1\.1\s*与\s*§9\.\d+\s*第\s*[\d、–—]+\s*条", "沿用第 3 章 3.1.1", s)
    s = re.sub(r"严格遵循第\s*6\s*章\s*6\.5\.1[、，,]?\s*§9\.\d+\s*第\s*[\d、–—]+\s*条与\s*§9\.\d+\s*第\s*[\d、–—]+\s*条", "严格遵循第 6 章 6.5.1", s)
    s = re.sub(r"按\s*§9\.\d+\s*第\s*[\d、–—]+\s*条[，,]\s*", "", s)
    s = re.sub(r"按\s*§9\.\d+\s*第\s*[\d、–—]+\s*条与\s*§9\.\d+\s*第\s*[\d、–—]+\s*条划分为", "划分为", s)
    s = re.sub(r"按第\s*6\s*章\s*6\.2\.2、6\.2\.4\s*与\s*§9\.\d+\s*确认\s*\d+", "按第 6 章 6.2.2、6.2.4", s)
    s = re.sub(r"已由\s*§9\.\d+\s*第\s*[\d、–—]+\s*条确定采用", "采用", s)
    s = re.sub(r"依据第\s*0\s*章\s*0\.5\.1\s*与\s*§9\.\d+\s*第\s*[\d、–—]+\s*条", "依据第 0 章 0.5.1", s)
    s = re.sub(r"依据\s*§9\.\d+\s*第\s*[\d、–—]+\s*条[，,]\s*", "", s)
    s = re.sub(r"按第\s*2\s*章\s*2\.7\s*节与\s*§9\.\d+\s*第\s*[\d、–—]+\s*条", "按第 2 章 2.7 节", s)
    s = re.sub(r"按\s*§9\.\d+\s*用小型冒烟验证", "用小型冒烟验证", s)
    s = re.sub(r"依据\s*§9\.\d+\s*第\s*[\d、–—]+\s*条与\s*§9\.\d+\s*(?:方向\s*\d+|第\s*[\d、–—]+\s*条)[，,]\s*", "", s)
    s = re.sub(r"但在\s*§9\.\d+\s*第\s*\d+\s*条确立“([^”]+)”之后", r"由于本规范确立了“\1”的语义", s)
    s = re.sub(r"本附录遵循\s*§9\.\d+\s*第\s*\d+\s*条（“([^”]+)”）[、，,]?\s*§9\.\d+\s*第\s*\d+\s*条（“([^”]+)”）与\s*§9\.\d+\s*第\s*\d+\s*条（“([^”]+)”）", r"本附录遵循内置断言设计准则（\1；\2；\3）", s)

    # Inline residual I/P0/E6/原则/大纲 phrases outside parens
    s = re.sub(r"渲染标签是否已按\s*I\d+-\d+\s*删除", "渲染标签是否已被负片删除", s)
    s = re.sub(r"\s*`P0-\d+`", "", s)
    s = re.sub(r"E6\s*B3\s*曾提出要求引脚声明区域\s*100%\s*被金属覆盖的独立类别\s*`pin_covered`；", "要求引脚声明区域 100% 被金属覆盖的独立类别 `pin_covered` 不予收录：", s)
    s = re.sub(r"原则第\s*3\s*节提及的“收集缺失的外部输入模式”", "“收集缺失的外部输入模式”", s)
    s = re.sub(r"为坚持原则\s*2\.2“([^”]+)”与原则\s*2\.11“([^”]+)”[，,]\s*", r"基于“\1”与“\2”的设计约束，", s)
    s = re.sub(r"按原则第\s*3\s*节[，,]\s*", "", s)
    s = re.sub(r"按大纲附录\s*E\s*与原则第\s*5\s*节[，,]\s*", "", s)
    s = re.sub(r"E5\s*实验表明[，,]\s*", "", s)
    s = re.sub(r"本附录汇集原则第\s*3\s*节、规范大纲与先导实验(?:（E1–E7）)?总结的", "本附录汇集", s)
    s = re.sub(r"与可能调整的\s*16\.4\.1–16\.4\.2\s*不同[，,]\s*", "", s)
    s = re.sub(r"验收示例（固化原例\s*1–6、P-65\s*校正与远端未知孔反例例\s*7）：", "验收示例：", s)
    s = re.sub(r"实测（E6R\s*第\s*2\s*节）表明", "实测表明", s)
    s = re.sub(r"消除\s*E6R\s*`P\d+`\s*中“[^”]+”的背离", "避免内部端口识别与官方工具链之间的背离", s)
    s = re.sub(r"及\s*`K11`\s*缓存陷阱", "及跨电气上下文缓存陷阱", s)
    s = re.sub(r"即可正确通过\s*`K11`\s*反例", "即可避免跨电气上下文误复用错误", s)
    s = re.sub(r"见第\s*6\s*章\s*6\.4\.6\s*及问题清单\s*I1-19", "见第 6 章 6.4.6", s)
    return s


def _normalize_punctuation(s: str) -> str:
    """Fix malformed adjacent punctuation left after stripping annotations (preserving code/math)."""
    slots: list[str] = []

    def hold(m: re.Match) -> str:
        slots.append(m.group(0))
        return f"\x00P{len(slots) - 1}\x00"

    protected = re.sub(r"`+[^`\n]+?`+|\$[^$\n]+?\$", hold, s)
    protected = re.sub(r"（）", "", protected)
    protected = re.sub(r"（[；，、\s]+", "（", protected)
    protected = re.sub(r"[；，、：:\s]+）", "）", protected)
    protected = re.sub(r"（）", "", protected)
    protected = re.sub(r"。；", "。", protected)
    protected = re.sub(r"；。", "。", protected)
    protected = re.sub(r"。。+", "。", protected)
    protected = re.sub(r"；；+", "；", protected)
    protected = re.sub(r"，，+", "，", protected)
    protected = re.sub(r"([。；！？])\s*$", r"\1", protected)
    for i in range(len(slots) - 1, -1, -1):
        protected = protected.replace(f"\x00P{i}\x00", slots[i])
    return protected


def clean_public_spec_markdown(text: str, filename: str = "") -> str:
    """Clean Laylark 0.2 spec Markdown for public online display and public repo export.

    Strips internal review/decision traceability annotations, internal-only document references,
    and malformed adjacent punctuation while keeping all normative semantics, error codes, math,
    and fenced code blocks (notably Appendix I.2 BaseTech prelude, MD5 7095291b...) intact.
    """
    stem = os.path.splitext(os.path.basename(filename))[0] if filename else ""
    lines = text.replace("\r\n", "\n").split("\n")
    out: list[str] = []
    in_fence = False
    skip_until_h2 = False

    for line in lines:
        if re.match(r"^\s*```", line):
            if not skip_until_h2:
                in_fence = not in_fence
                out.append(line)
            continue
        if in_fence:
            out.append(line)
            continue

        # Chapter-specific whole-section / whole-note exclusions of internal audit history
        if stem == "20-errors":
            if line.startswith("## 20.4 "):
                skip_until_h2 = True
                continue
            if skip_until_h2:
                if re.match(r"^##\s+", line):
                    skip_until_h2 = False
                else:
                    continue
            if line.startswith("**0.1 冻结前的草案码**") or line.startswith("**新旧写法对照**"):
                continue
        if stem == "01-syntax" and line.startswith("注：第 1 批第 3 章 3.2.1 节撰写于"):
            continue
        if stem == "appendix-a-builtins" and (
            line.startswith("## A.11 汇总审计索引") or re.match(r"^##\s+A\.11\b", line)
        ):
            break  # non-normative review log at the end of Appendix A
        if stem == "appendix-d-release" and "3dc739e" in line:
            continue

        s = line
        if stem == "20-errors":
            s = re.sub(r"此前汇总核查发现的正文未编号错误、跨章条件重叠及章内描述偏差已由作者决定逐项定案并回改到各章，处理结果见\s*20\.4\s*节。", "", s)
        if stem == "appendix-b-assertions" and ("ISSUES-" + "batch3.md") in s:
            s = "基于原子检查、不纳入工艺专用组合规则与宁愿漏报而不误报的设计边界，以下候选断言类别**不收录**为 Laylark 0.2 内置断言类别："

        # 1. Strip full-width square-bracket internal traceability & draft-outline notes
        s = re.sub(r"\s*［依据：[^］]*］", "", s)
        s = re.sub(r"\s*［补定义］(?:（[^）]*）)?", "", s)
        s = re.sub(r"\s*［(?:\u4e3b\u7ba1[^］]*确认|工程协调收窄：[^］]*|待随[^］]*重订)］", "", s)
        s = re.sub(r"\s*［注：本条[^］]*大纲中标明[^］]*］", "", s)
        # Keep normative ［已作废］ while stripping internal trace suffix inside it
        s = re.sub(r"［已作废[，,；;][^］]*］", "［已作废］", s)

        # 2. Clean innermost full-width parentheses repeatedly (handles nested parens)
        for _ in range(3):
            new_s = re.sub(r"（([^（）]+)）", _clean_paren, s)
            if new_s == s:
                break
            s = new_s

        # 3. Clean remaining outer-paren trailing decision-doc tags & prose traces
        s = re.sub(r"（取代决定文件[^（）]*）", "", s)
        s = re.sub(r"[，,；;]\s*决定文件\s*[^（）|]+(?=）)", "", s)
        s = _clean_prose_traces(s)

        # 4. Run one more paren pass in case prose cleanup exposed an empty/trace-only paren
        s = re.sub(r"（([^（）]+)）", _clean_paren, s)

        # Removing earlier clauses can expose a review note at the start of a
        # parenthesis. Keep the normative qualifications that follow the note.
        s = s.replace("（0.2 演进\u88c1\u5b9a 2026-12-18）", "")
        s = s.replace("（0.2 r2/r3 拍板）", "").replace("，0.2 r2/r3 拍板", "")
        s = s.replace("（0.2 r2 拍板剥离 `root_id`）", "（不含 `root_id`）")
        s = re.sub(r"（0\.2 r2 (?:更新|新增)，", "（", s)
        s = _normalize_punctuation(s)

        if line.strip() and not s.strip():
            continue
        if not s and out and not out[-1]:  # compact prose only, never fenced source
            continue
        out.append(s)

    return "\n".join(out).rstrip() + "\n"


def sanitize_spec_markdown(text: str, chapter_file: str = "") -> str:
    """Backward-compatible alias for clean_public_spec_markdown()."""
    return clean_public_spec_markdown(text, filename=chapter_file)


# ---- Public-facing sanitizer for docs/spec/laylark_builtins.pyi -------------------------

_PYI_HASH_RE = re.compile(r"\b(?:726af7a|8b53668|9af49f9|d98fa2b|f8ee98c2|fc7833a29f5df17012d23586ec08bd8c)\b")
_PYI_INTERNAL_CODE_RE = re.compile(
    r"726af7a|8b53668|9af49f9|d98fa2b|f8ee98c2|fc7833a29f5df17012d23586ec08bd8c|"
    r"654ce445ced26d2c39b30ffd20603cda|P0-\d+|P-51\.7|toolchain\.md|geom/values\.py|prototype/laylark"
)
_PYI_PURE_TRACE_PAREN_RE = re.compile(
    r"^\s*(?:"
    r"(?:(?:R[1-3](?:/R[1-3])*|L[1-4](?:-\d+)?|R\d+-\d+|item\s+\d+|rule\s+[①-⑨]|[①-⑨]+|Plan\s+N-A)(?:[\s+,/]+|$))+"
    r"|excluded by L4"
    r"|`?(?:726af7a|8b53668|9af49f9|d98fa2b)`?\s*§[\d.()–-]+"
    r"|`?P0-\d+`?(?:\s+confirmed in Round\s+\d+)?"
    r"|see\s+`?docs/design/[^`]+`?(?:\s*§[\d.]+)?"
    r"|`?toolchain\.md`?\s*§[\d.]+"
    r")\s*$"
)


def _clean_balanced_parens(s: str) -> str:
    """Walk balanced (...) spans (skipping protected placeholders) and strip/trim internal trace parens."""
    out: list[str] = []
    i, n = 0, len(s)
    while i < n:
        if s[i] == "(":
            # Find matching closing ')'
            depth = 1
            j = i + 1
            while j < n and depth > 0:
                if s[j] == "(":
                    depth += 1
                elif s[j] == ")":
                    depth -= 1
                j += 1
            if depth == 0:
                inner = s[i + 1 : j - 1]
                # Preserve genuine empty parentheses () (should already be protected if inside backticks)
                if not inner.strip():
                    out.append(s[i:j])
                    i = j
                    continue
                # Recursively clean nested parens inside inner first
                inner_clean = _clean_balanced_parens(inner)
                # Case 1: entire paren is an internal trace tag -> drop it (and one preceding space)
                if _PYI_PURE_TRACE_PAREN_RE.match(inner_clean):
                    if out and out[-1].endswith(" "):
                        out[-1] = out[-1][:-1]
                    i = j
                    continue
                # Case 2: leading commit hash prefix inside paren, e.g. (`726af7a` §8.1; ...) or (`726af7a` §4.2(4): ...)
                inner_clean = re.sub(
                    r"^`?(?:726af7a|8b53668|9af49f9|d98fa2b)`?\s*§[\d.()–-]+(?:\(\d+\))?\s*[;:]\s*",
                    "",
                    inner_clean,
                )
                # Case 3: leading `P0-1`, ...
                inner_clean = re.sub(r"^`P0-\d+`,\s*", "", inner_clean)
                # Case 4: trailing `, `d98fa2b` §4.3` or `, `P0-4`` or `, §6.4.5 R2-5`
                inner_clean = re.sub(r",\s*`?(?:726af7a|8b53668|9af49f9|d98fa2b)`?\s*§[\d.()–-]+$", "", inner_clean)
                inner_clean = re.sub(r",\s*`P0-\d+`$", "", inner_clean)
                inner_clean = re.sub(r"(,\s*§[\d.]+)\s+R\d+-\d+$", r"\1", inner_clean)
                inner_clean = re.sub(r"\s*/\s*`P-51\.7`", "", inner_clean)
                inner_clean = re.sub(r",\s*(?:L[1-4]|R[1-3])(?:\s*\+\s*(?:L[1-4]|R[1-3]))*$", "", inner_clean)
                if not inner_clean.strip():
                    if out and out[-1].endswith(" "):
                        out[-1] = out[-1][:-1]
                else:
                    out.append("(" + inner_clean + ")")
                i = j
                continue
        out.append(s[i])
        i += 1
    return "".join(out)


def _clean_pyi_text_block(s: str, is_comment: bool = False) -> str:
    """Clean internal review-round, ruling, and commit annotations from a .pyi comment/docstring.

    All legitimate inline code spans (`tuple[()]`, `@abstract()`, `tech().render_pin(obj)`, etc.)
    are protected from regex transforms and balanced parentheses are never truncated.
    """
    # Whole-line drops for internal-only comments
    if is_comment and (
        "predecessor R2 MD5" in s
        or "654ce445ced26d2c39b30ffd20603cda" in s
        or "fc7833a29f5df17012d23586ec08bd8c" in s
    ):
        return "#"
    if is_comment and "while prototype" in s and "Appendix A.1.1" in s:
        return "# Note: Appendix A.1.1 allows keyword args on Laylark built-ins; this stub uses"
    if is_comment and "`geom/values.py`" in s:
        return "# positional-only `/` on `region()` overloads for static overload dispatch."
    if is_comment and "`toolchain.md`" in s:
        return "#"

    s = re.sub(r"\n- \[CONFIRMED 0\.2\].*?(?=\n- \[STUB-ONLY\])", "", s, flags=re.S)
    s = s.replace(" (2026-12-18 modules + netlist_map evolution)", "")
    s = s.replace("§I.4.1, 2026-12-18", "§I.4.1")
    s = s.replace("0.2 (2026-12-18; replaced by", "0.2 (replaced by")
    s = s.replace("A2 read-only", "read-only").replace("- A2: ", "- ").replace("- A3: ", "- ")
    s = s.replace("`A3` traces remote", "The checker traces remote")
    # Exact targeted text replacements before code-span protection
    s = s.replace("(R1 L1-L4 + R2 + R3 frozen baseline)", "(Laylark 0.2 frozen baseline)")
    s = s.replace(" and\n  `prototype/laylark/prelude/prelude.lyk`", "")
    s = s.replace(",\n  `prototype/laylark/prelude/prelude.lyk`", "")
    s = s.replace(" (§9.27) and", " and")
    s = s.replace("`prototype/laylark/prelude/prelude.lyk`", "`BaseTech` in Appendix I")
    s = s.replace("(`geometry@0.1.0`,\n  `f8ee98c2`, dir MD5 `fc7833a29f5df17012d23586ec08bd8c`)", "(`geometry@0.1.0`)")
    s = s.replace("(`geometry@0.1.0`, commit `f8ee98c2`, dir MD5", "(`geometry@0.1.0`, search root `stdlib/`):")
    s = s.replace("(§9.1.4)", "(§9.2)")
    s = s.replace("(§9.19)", "(§18.1.3)")
    s = s.replace(" (§9.27, Appendix I §I.4.1)", " (Appendix I §I.4.1)")
    s = s.replace(" (Laylark 0.2 frozen baseline, §9.27)", " (Laylark 0.2 frozen baseline)")
    s = s.replace("Locked R3 vectors:", "Reference vectors:")
    s = s.replace("report bytes differ from pre-R1 even with zero", "report bytes reflect this warning even with zero")
    s = s.replace("Per `726af7a` §7.3, named ", "Named ")

    # Drop the [CONFIRMED R1/R2/R3] legend bullet in the module header docstring
    s = re.sub(r"\n- \[CONFIRMED R1/R2/R3\]:.*?(?=\n- \[STUB-ONLY\])", "", s, flags=re.S)

    # Protect all normal backtick code spans (those NOT referencing internal hashes/files/P0/P-51.7)
    slots: list[str] = []

    def hold_code(m: re.Match) -> str:
        tok = m.group(0)
        if _PYI_INTERNAL_CODE_RE.search(tok):
            return tok
        slots.append(tok)
        return f"\x00C{len(slots) - 1}\x00"

    s = re.sub(r"`[^`\n]+`", hold_code, s)

    # Normalize status tags
    s = re.sub(r"(\[NORMATIVE 0\.2[^\]]*\])\s*\+\s*\[CONFIRMED[^\]]*\]", r"\1", s)
    s = re.sub(r"\[CONFIRMED[^\]]*\]\s*\+\s*(\[STUB-ONLY\])", r"\1", s)
    s = re.sub(r"\s+\[CONFIRMED[^\]]*\](\s+for\s+)", r"\1", s)

    def _replace_confirmed(m: re.Match) -> str:
        inner = m.group(1)
        secs = []
        if not _PYI_HASH_RE.search(inner):
            for sec in re.findall(r"(?:§(?!9\.(?:1\d|2\d))\d+(?:\.\d+)*(?:-\d+(?:\.\d+)*)?|Appendix\s+[A-I])", inner):
                if sec not in secs:
                    secs.append(sec)
        if secs:
            return "[NORMATIVE 0.2 — " + ", ".join(secs) + "]"
        return "[NORMATIVE 0.2]"

    s = re.sub(r"\[CONFIRMED([^\]]*)\]", _replace_confirmed, s)

    # Clean balanced parentheses cleanly (never breaks on nested () or protected code spans!)
    s = _clean_balanced_parens(s)

    # Remaining non-paren inline trace wording (including multi-line comment splits)
    s = re.sub(r"\(`P0-\d+`,\s*", "(", s)
    s = re.sub(r"\s+in Round\s+[123]\b", "", s)
    s = re.sub(r"\s+in R[123]\b", "", s)
    s = re.sub(r";\s*`P0-\d+`\s+guards\s+", "; guards ", s)
    s = re.sub(r"\+\s*`P0-1`\s+", "+ ", s)
    s = re.sub(r",\s*`P0-2`\s+", ", ", s)
    s = re.sub(r",\s*`P0-3`\s+", ", ", s)
    s = re.sub(r"and\s+`P0-4`\s+", "and ", s)
    s = re.sub(r"\bH2\s+value encoding\b", "Value encoding", s)
    s = re.sub(r"§9\.(?:1\d|2\d)", "", s)
    s = re.sub(r"  +(?=[.,;:])", "", s)

    # Restore protected inline code spans verbatim
    for idx in range(len(slots) - 1, -1, -1):
        s = s.replace(f"\x00C{idx}\x00", slots[idx])
    return s


def clean_public_builtins_pyi(text: str) -> str:
    """Clean internal review/ruling/commit notes from laylark_builtins.pyi comments & docstrings.

    Preserves every Python declaration, signature, type annotation, and literal intact, and
    validates the resulting text with ast.parse().
    """
    src = text.replace("\r\n", "\n")
    src = re.sub(r"(?m)^# Verification Baseline .*\n(?:#.*\n?)*\Z", "", src)
    tree = ast.parse(src)

    # Precompute 1-based line start offsets
    lines = src.splitlines(keepends=True)
    line_starts = [0]
    for ln in lines:
        line_starts.append(line_starts[-1] + len(ln))

    def to_offset(row: int, col: int) -> int:
        return line_starts[row - 1] + col

    def ast_offset(row, byte_col):
        return to_offset(row, len(lines[row - 1].encode("utf-8")[:byte_col].decode("utf-8")))

    # Collect (start, end, is_comment) spans for all AST docstrings and all tokenize COMMENT tokens
    spans: list[tuple[int, int, bool]] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant) and isinstance(node.value.value, str):
            val = node.value
            if val.end_lineno is not None and val.end_col_offset is not None:
                spans.append((ast_offset(val.lineno, val.col_offset), ast_offset(val.end_lineno, val.end_col_offset), False))

    for tok in tokenize.generate_tokens(io.StringIO(src).readline):
        if tok.type == tokenize.COMMENT:
            spans.append((to_offset(*tok.start), to_offset(*tok.end), True))

    # Apply replacements from back to front so offsets stay exact
    spans.sort(key=lambda x: x[0], reverse=True)
    buf = src
    for start, end, is_comment in spans:
        chunk = buf[start:end]
        cleaned = _clean_pyi_text_block(chunk, is_comment=is_comment)
        buf = buf[:start] + cleaned + buf[end:]

    # Drop lone empty `#` lines left behind by removed predecessor-MD5 comments
    out_lines = []
    for ln in buf.split("\n"):
        if ln == "#":
            continue
        out_lines.append(ln.rstrip())
    result = "\n".join(out_lines).rstrip() + "\n"

    # Hard syntax verification: cleaned stub MUST parse cleanly as valid Python .pyi
    ast.parse(result)
    return result


# ---- Lightweight LaTeX math -> clean HTML / Unicode -------------------------------------

_MATH_SYMBOLS = [
    (r"\leftrightarrow", "↔"),
    (r"\leftarrow", "←"),
    (r"\rightarrow", "→"),
    (r"\supsetneq", "⊋"),
    (r"\subsetneq", "⊊"),
    (r"\supseteq", "⊇"),
    (r"\subseteq", "⊆"),
    (r"\varepsilon", "ε"),
    (r"\varnothing", "∅"),
    (r"\emptyset", "∅"),
    (r"\setminus", "∖"),
    (r"\downarrow", "↓"),
    (r"\uparrow", "↑"),
    (r"\mapsto", "↦"),
    (r"\bigcup", "⋃"),
    (r"\lfloor", "⌊"),
    (r"\rfloor", "⌋"),
    (r"\lceil", "⌈"),
    (r"\rceil", "⌉"),
    (r"\lvert", "|"),
    (r"\rvert", "|"),
    (r"\notin", "∉"),
    (r"\times", "×"),
    (r"\Delta", "Δ"),
    (r"\theta", "θ"),
    (r"\oplus", "⊕"),
    (r"\partial", "∂"),
    (r"\cdot", "·"),
    (r"\circ", "°"),
    (r"\dots", "…"),
    (r"\land", "∧"),
    (r"\quad", "\u2003"),
    (r"\left", ""),
    (r"\right", ""),
    (r"\neq", "≠"),
    (r"\ne", "≠"),
    (r"\le", "≤"),
    (r"\ge", "≥"),
    (r"\in", "∈"),
    (r"\cup", "∪"),
    (r"\cap", "∩"),
    (r"\sim", "∼"),
    (r"\mid", "∣"),
    (r"\sum", "∑"),
    (r"\rho", "ρ"),
    (r"\pi", "π"),
    (r"\to", "→"),
    (r"\min", '<span class="m-op">min</span>'),
    (r"\max", '<span class="m-op">max</span>'),
    (r"\gcd", '<span class="m-op">gcd</span>'),
    (r"\bmod", '<span class="m-op">mod</span>'),
]
_MATH_BB = {"R": "ℝ", "Z": "ℤ", "N": "ℕ", "Q": "ℚ"}


def _read_group(s: str, i: int) -> tuple[str, int]:
    """Read either a balanced { ... } group or a single token (command or char) starting at i."""
    n = len(s)
    while i < n and s[i] == " ":
        i += 1
    if i >= n:
        return "", i
    if s[i] == "{":
        depth = 0
        start = i + 1
        j = i
        while j < n:
            ch = s[j]
            if ch == "\\" and j + 1 < n:
                j += 2
                continue
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    return s[start:j], j + 1
            j += 1
        return s[start:], n
    if s[i] == "\\":
        j = i + 1
        if j < n and s[j].isalpha():
            while j < n and s[j].isalpha():
                j += 1
            return s[i:j], j
        if j < n:
            return s[i:j + 1], j + 1
    return s[i], i + 1


def _render_math_inner(tex: str, display: bool = False) -> str:
    out: list[str] = []
    i, n = 0, len(tex)
    while i < n:
        ch = tex[i]
        if ch == "\\":
            if i + 1 < n and tex[i + 1] in (",", ";", " ", "%", "_", "{", "}", "|"):
                nxt = tex[i + 1]
                if nxt in (",", ";"):
                    out.append("\u2009")
                elif nxt == " ":
                    out.append(" ")
                else:
                    out.append(html.escape(nxt))
                i += 2
                continue
            m = re.match(r"\\[A-Za-z]+", tex[i:])
            if m:
                cmd = m.group(0)
                j = i + len(cmd)
                if cmd == r"\text":
                    arg, i = _read_group(tex, j)
                    out.append(f'<span class="m-txt">{_render_math_text(arg)}</span>')
                    continue
                if cmd == r"\operatorname":
                    arg, i = _read_group(tex, j)
                    out.append(f'<span class="m-op">{_render_math_text(arg)}</span>')
                    continue
                if cmd == r"\mathbb":
                    arg, i = _read_group(tex, j)
                    mapped = "".join(_MATH_BB.get(c, html.escape(c)) for c in arg.strip())
                    out.append(f'<span class="m-bb">{mapped}</span>')
                    continue
                if cmd == r"\mathcal":
                    arg, i = _read_group(tex, j)
                    out.append(f'<span class="m-cal">{html.escape(arg.strip())}</span>')
                    continue
                if cmd == r"\vec":
                    arg, i = _read_group(tex, j)
                    out.append(f'<span class="m-vec">{_render_math_inner(arg, False)}</span>')
                    continue
                if cmd == r"\overline":
                    arg, i = _read_group(tex, j)
                    out.append(f'<span class="m-over">{_render_math_inner(arg, False)}</span>')
                    continue
                if cmd == r"\mathbin":
                    arg, i = _read_group(tex, j)
                    out.append(f" {_render_math_inner(arg, False)} ")
                    continue
                if cmd == r"\sqrt":
                    arg, i = _read_group(tex, j)
                    inner = _render_math_inner(arg, False)
                    if len(arg.strip()) <= 2 and "\\" not in arg:
                        out.append(f"√{inner}")
                    else:
                        out.append(f'<span class="m-sqrt">√<span class="m-rad">{inner}</span></span>')
                    continue
                if cmd == r"\frac":
                    num, j = _read_group(tex, j)
                    den, i = _read_group(tex, j)
                    nh = _render_math_inner(num, False)
                    dh = _render_math_inner(den, False)
                    if display:
                        out.append(f'<span class="m-frac"><span class="m-num">{nh}</span>'
                                   f'<span class="m-den">{dh}</span></span>')
                    else:
                        out.append(f'<span class="m-frac-in"><span class="m-num">{nh}</span>'
                                   f'<span class="m-slash">/</span><span class="m-den">{dh}</span></span>')
                    continue
                matched = False
                for sym, rep in _MATH_SYMBOLS:
                    if cmd == sym:
                        out.append(rep)
                        i = j
                        matched = True
                        break
                if matched:
                    continue
                out.append(html.escape(cmd))
                i = j
                continue
        if ch in ("^", "_"):
            arg, i = _read_group(tex, i + 1)
            if ch == "^" and arg.strip() == r"\circ":
                out.append("°")
            else:
                tag = "sup" if ch == "^" else "sub"
                out.append(f"<{tag}>{_render_math_inner(arg, False)}</{tag}>")
            continue
        if ch in ("{", "}"):
            i += 1
            continue
        if ch == "-" and (not out or out[-1].endswith((" ", "(", "[", ",", "=", "<", ">", "≤", "≥", "+", "−"))):
            out.append("−")
            i += 1
            continue
        out.append(html.escape(ch))
        i += 1
    return "".join(out)


def _render_math_text(s: str) -> str:
    """Inside \\text{...} or \\operatorname{...}, keep literal text with escaped underscores."""
    s = s.replace(r"\_", "_").replace(r"\%", "%").replace(r"\{", "{").replace(r"\}", "}")
    return html.escape(s)


def render_math(tex: str, display: bool = False) -> str:
    inner = _render_math_inner(tex.strip(), display=display)
    if display:
        return f'<div class="math-block">{inner}</div>'
    return f'<span class="math">{inner}</span>'


# ---- Heading parsing & anchors ----------------------------------------------------------

_EN_KIND_SUFFIX_RE = re.compile(
    r"\s*\((?:"
    r"normative|informative|deleted[^)]*|removed[^)]*|"
    r"[A-Z]\.\d+[^)]*(?:normative|informative)[^)]*"
    r")\)\s*$",
    re.I,
)


def parse_spec_heading(first_line: str) -> tuple[str, str, str] | None:
    """Parse a spec chapter's first H1 into (lang, prefix, title), supporting both Chinese
    working/reference headings ('# 第 0 章 ...' / '# 附录 A ...') and authoritative English
    headings ('# Chapter 0. ... (Normative)' / '# Appendix A ...'). Returns None if unrecognized."""
    s = first_line.strip()
    m_zh = re.match(r"^#\s*(第\s*\d+\s*章|附录\s*[A-Z])(?:[\s　:：—–-]+(.+))?$", s)
    if m_zh:
        raw_title = (m_zh.group(2) or "").strip()
        title = re.sub(r"（[^）]*）$", "", raw_title).strip() or "（已删除）"
        return "zh", m_zh.group(1), title
    m_en = re.match(
        r"^#\s*(Chapter|Appendix)\s+(\d+|[A-Z])(?:\s*(?:[.:—–-]+)\s*(.*)|\s+(.+))?$",
        s,
        re.I,
    )
    if m_en:
        kind = m_en.group(1).capitalize()
        raw_num = m_en.group(2)
        if kind == "Chapter" and raw_num.isdigit():
            prefix = f"Chapter {int(raw_num)}"
        elif kind == "Appendix" and raw_num.isalpha():
            prefix = f"Appendix {raw_num.upper()}"
        else:
            return None
        raw_title = (m_en.group(3) if m_en.group(3) is not None else (m_en.group(4) or "")).strip()
        raw_title = re.sub(r"^[.:—–-]+\s*", "", raw_title).strip()
        title = _EN_KIND_SUFFIX_RE.sub("", raw_title).strip()
        if not title or re.fullmatch(r"(?:deleted|removed)\b.*", title, re.I):
            title = "(deleted)"
        return "en", prefix, title
    return None


def _heading_id(plain: str, used: set[str]) -> str:
    m = re.match(
        r"^(?:第\s*(\d+)\s*章|[Cc]hapter\s+(\d+)|附录\s*([A-Z])|[Aa]ppendix\s+([A-Z])"
        r"|(?:[Ss]ection\s+)?([A-Z]\.\d+(?:\.\d+)*|\d+\.\d+(?:\.\d+)*))\b",
        plain.strip(),
    )
    if m:
        ch_no = m.group(1) or m.group(2)
        app_id = m.group(3) or m.group(4)
        if ch_no:
            base = f"ch-{int(ch_no)}"
        elif app_id:
            base = f"app-{app_id.lower()}"
        else:
            base = "s-" + m.group(5).lower().replace(".", "-")
    else:
        slug = re.sub(r"[^\w\u4e00-\u9fff-]+", "-", plain.strip().lower()).strip("-")
        base = f"s-{slug[:48]}" if slug else "section"
    cand = base
    k = 2
    while cand in used:
        cand = f"{base}-{k}"
        k += 1
    used.add(cand)
    return cand


def _plain_heading(md: str) -> str:
    s = re.sub(r"`([^`]+)`", r"\1", md)
    s = re.sub(r"\*\*([^*]+)\*\*", r"\1", s)
    s = re.sub(r"\*([^*]+)\*", r"\1", s)
    s = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", s)
    s = re.sub(r"\$([^$]+)\$", r"\1", s)
    return s.strip()


# ---- Inline Markdown --------------------------------------------------------------------

_LINK_RE = re.compile(r"\[([^\]]+)\]\(([^)\s]+)\)")
_STRONG_RE = re.compile(r"\*\*(.+?)\*\*")
_EM_RE = re.compile(r"(?<!\*)\*(?!\s)(.+?)(?<!\s)\*(?!\*)")


def _rewrite_href(href: str, chapter_files: set[str] | None) -> str:
    if href.startswith(("http://", "https://", "mailto:", "#")):
        return href
    path, hash_sep, frag = href.partition("#")
    if path.endswith(".md"):
        prefix, sep, base = path.rpartition("/")
        stem = base[:-3]
        if prefix in ("", ".", "..", "zh") and (chapter_files is None or stem in chapter_files):
            return f"{prefix}{sep}{stem}.html" + (hash_sep + frag if hash_sep else "")
    return href


def render_inline(text: str, chapter_files: set[str] | None = None) -> str:
    """Render inline Markdown: code spans, $math$, links, <br>, **strong**, *em*."""
    slots: list[str] = []

    def hold(rendered: str) -> str:
        idx = len(slots)
        slots.append(rendered)
        return f"\x00S{idx}\x00"

    # 1. Code spans (double or single backticks)
    def sub_code(m: re.Match) -> str:
        raw = m.group(2)
        if len(m.group(1)) >= 2 and raw.startswith(" ") and raw.endswith(" ") and raw.strip():
            raw = raw[1:-1]
        return hold(f"<code>{html.escape(raw)}</code>")

    text = re.sub(r"(`+)(.+?)\1", sub_code, text)

    # 2. Inline math $...$
    def sub_math(m: re.Match) -> str:
        return hold(render_math(m.group(1), display=False))

    text = re.sub(r"(?<!\\)\$([^$\n]+?)(?<!\\)\$", sub_math, text)

    # 3. Safe <br> tags (used in Appendix A summary tables)
    text = re.sub(r"<br\s*/?>", lambda _: hold("<br>"), text, flags=re.I)

    # 4. Markdown links [label](href)
    def sub_link(m: re.Match) -> str:
        label = render_inline_emph(html.escape(m.group(1)))
        href = _rewrite_href(m.group(2).strip(), chapter_files)
        return hold(f'<a href="{html.escape(href, quote=True)}">{label}</a>')

    text = _LINK_RE.sub(sub_link, text)

    # 5. Escape remaining text and apply bold / italic
    out = render_inline_emph(html.escape(text))

    # 6. Restore placeholders (iterate in reverse so nested placeholders restore cleanly)
    for i in range(len(slots) - 1, -1, -1):
        out = out.replace(f"\x00S{i}\x00", slots[i])
    return out


def render_inline_emph(escaped: str) -> str:
    escaped = _STRONG_RE.sub(r"<strong>\1</strong>", escaped)
    escaped = _EM_RE.sub(r"<em>\1</em>", escaped)
    return escaped


# ---- Tables -----------------------------------------------------------------------------

_TABLE_SEP_RE = re.compile(r"^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)*\|?\s*$")


def _split_table_row(line: str) -> list[str]:
    """Split a Markdown table row on unescaped `|` outside backtick code spans and `$...$` math."""
    s = line.strip()
    if s.startswith("|"):
        s = s[1:]
    if s.endswith("|") and not s.endswith(r"\|"):
        s = s[:-1]
    cells: list[str] = []
    buf: list[str] = []
    in_code = False
    in_math = False
    i, n = 0, len(s)
    while i < n:
        ch = s[i]
        if ch == "`" and not in_math:
            in_code = not in_code
            buf.append(ch)
            i += 1
        elif ch == "\\" and i + 1 < n and s[i + 1] == "|":
            buf.append("|")
            i += 2
        elif ch == "\\" and i + 1 < n and s[i + 1] == "$":
            buf.append(s[i:i + 2])
            i += 2
        elif ch == "$" and not in_code:
            in_math = not in_math
            buf.append(ch)
            i += 1
        elif ch == "|" and not in_code and not in_math:
            cells.append("".join(buf).strip())
            buf = []
            i += 1
        else:
            buf.append(ch)
            i += 1
    cells.append("".join(buf).strip())
    return cells


def _table_aligns(sep_line: str) -> list[str]:
    aligns = []
    for cell in _split_table_row(sep_line):
        c = cell.strip()
        if c.startswith(":") and c.endswith(":"):
            aligns.append("center")
        elif c.endswith(":"):
            aligns.append("right")
        else:
            aligns.append("")
    return aligns


def _is_table_start(lines: list[str], i: int) -> bool:
    if i + 1 >= len(lines):
        return False
    return "|" in lines[i] and bool(_TABLE_SEP_RE.match(lines[i + 1]))


# ---- Block parser -----------------------------------------------------------------------

_HEADING_RE = re.compile(r"^(#{1,6})\s+(.+?)\s*#*\s*$")
_FENCE_RE = re.compile(r"^(\s*)```([^\s`]*)\s*$")
_HR_RE = re.compile(r"^\s*(?:-{3,}|\*{3,}|_{3,})\s*$")
_LIST_RE = re.compile(r"^(\s*)(?:([-*+])|(\d+)\.)\s+(.*)$")
_ERR_CODE_CELL_RE = re.compile(r"^`(E\d+-\d+)`$")


def render_markdown(
    text: str,
    highlight_fn=None,
    chapter_files: set[str] | None = None,
    add_error_ids: bool = False,
) -> tuple[str, list[tuple[int, str, str]], str]:
    """Render Markdown text -> (html_body, toc_entries, title_plain).

    toc_entries is a list of (level, anchor_id, plain_title) for h2/h3 headings.
    The first h1 heading is returned as title_plain and omitted from html_body (the page template
    renders the chapter hero h1 cleanly), unless there are additional h1s.
    """
    lines = text.replace("\r\n", "\n").split("\n")
    out: list[str] = []
    toc: list[tuple[int, str, str]] = []
    used_ids: set[str] = set()
    title_plain = ""
    seen_first_h1 = False

    def render_code_block(code_lines: list[str], lang: str) -> str:
        raw = "\n".join(code_lines)
        low = lang.lower()
        if highlight_fn is not None and low in ("python", "py", "laylark", "lyk", ""):
            hlines = highlight_fn(raw)
            inner = "\n".join(hlines)
            cls = "spec-code"
        else:
            inner = html.escape(raw)
            cls = "spec-code spec-code-plain"
        badge = f'<figcaption>{html.escape(low)}</figcaption>' if low else ""
        return f'<figure class="code {cls}">{badge}<pre><code>{inner}</code></pre></figure>'

    def render_blocks(i: int, end: int) -> int:
        nonlocal title_plain, seen_first_h1
        while i < end:
            line = lines[i]
            if not line.strip():
                i += 1
                continue

            # Fenced code block
            fm = _FENCE_RE.match(line)
            if fm:
                lang = fm.group(2)
                i += 1
                buf = []
                while i < end and not re.match(r"^\s*```\s*$", lines[i]):
                    buf.append(lines[i])
                    i += 1
                if i < end:
                    i += 1
                out.append(render_code_block(buf, lang))
                continue

            # Display math block $$...$$
            if line.strip().startswith("$$"):
                stripped = line.strip()
                if stripped.endswith("$$") and len(stripped) > 4:
                    out.append(render_math(stripped[2:-2], display=True))
                    i += 1
                    continue
                buf = [stripped[2:]]
                i += 1
                while i < end:
                    cur = lines[i].strip()
                    if cur.endswith("$$"):
                        buf.append(cur[:-2])
                        i += 1
                        break
                    buf.append(lines[i])
                    i += 1
                out.append(render_math("\n".join(buf), display=True))
                continue

            # ATX Heading
            hm = _HEADING_RE.match(line)
            if hm:
                lvl = len(hm.group(1))
                raw_h = hm.group(2).strip()
                plain = _plain_heading(raw_h)
                if lvl == 1 and not seen_first_h1:
                    seen_first_h1 = True
                    title_plain = plain
                    i += 1
                    continue
                hid = _heading_id(plain, used_ids)
                if lvl in (2, 3):
                    toc.append((lvl, hid, plain))
                h_html = render_inline(raw_h, chapter_files)
                out.append(f'<h{lvl} id="{hid}">{h_html}'
                           f'<a class="h-anchor" href="#{hid}" aria-label="#">#</a></h{lvl}>')
                i += 1
                continue

            # Horizontal rule
            if _HR_RE.match(line):
                out.append("<hr>")
                i += 1
                continue

            # Table
            if _is_table_start(lines, i):
                headers = _split_table_row(lines[i])
                aligns = _table_aligns(lines[i + 1])
                i += 2
                body_rows = []
                while i < end and lines[i].strip() and "|" in lines[i]:
                    body_rows.append(_split_table_row(lines[i]))
                    i += 1
                th_cells = []
                for c, cell in enumerate(headers):
                    al = f' style="text-align:{aligns[c]}"' if c < len(aligns) and aligns[c] else ""
                    th_cells.append(f"<th{al}>{render_inline(cell, chapter_files)}</th>")
                th_html = "".join(th_cells)
                tr_parts = []
                for row in body_rows:
                    row_id = ""
                    if add_error_ids and row:
                        em = _ERR_CODE_CELL_RE.match(row[0].strip())
                        if em:
                            row_id = f' id="{em.group(1)}"'
                    tds = []
                    for c in range(len(headers)):
                        val = row[c] if c < len(row) else ""
                        al = f' style="text-align:{aligns[c]}"' if c < len(aligns) and aligns[c] else ""
                        tds.append(f"<td{al}>{render_inline(val, chapter_files)}</td>")
                    tr_parts.append(f"<tr{row_id}>{''.join(tds)}</tr>")
                out.append(
                    f'<div class="table-wrap spec-table"><table>'
                    f'<thead><tr>{th_html}</tr></thead>'
                    f'<tbody>{"".join(tr_parts)}</tbody></table></div>'
                )
                continue

            # Blockquote
            if line.lstrip().startswith(">"):
                qbuf = []
                while i < end and lines[i].lstrip().startswith(">"):
                    qbuf.append(re.sub(r"^\s*>\s?", "", lines[i]))
                    i += 1
                inner_html, _, _ = render_markdown("\n".join(qbuf), highlight_fn, chapter_files, False)
                out.append(f"<blockquote>{inner_html}</blockquote>")
                continue

            # List (supports nested ul/ol and indented continuation lines)
            lm = _LIST_RE.match(line)
            if lm:
                i = _render_list(i, end)
                continue

            # Paragraph
            pbuf = [line.strip()]
            i += 1
            while i < end:
                nxt = lines[i]
                if (not nxt.strip() or _HEADING_RE.match(nxt) or _FENCE_RE.match(nxt)
                        or nxt.strip().startswith("$$") or _HR_RE.match(nxt)
                        or nxt.lstrip().startswith(">") or _LIST_RE.match(nxt)
                        or _is_table_start(lines, i)):
                    break
                pbuf.append(nxt.strip())
                i += 1
            out.append(f'<p>{render_inline(" ".join(pbuf), chapter_files)}</p>')
        return i

    def _render_list(i: int, end: int) -> int:
        # Stack of (indent, tag) where tag is 'ul' or 'ol'
        stack: list[tuple[int, str]] = []

        def open_list(indent: int, tag: str):
            out.append(f"<{tag}>")
            stack.append((indent, tag))

        def close_to(indent: int, tag: str | None = None):
            while stack and (stack[-1][0] > indent or (tag and stack[-1][0] == indent and stack[-1][1] != tag)):
                _, t = stack.pop()
                out.append(f"</li></{t}>")

        while i < end:
            line = lines[i]
            if not line.strip():
                # Peek ahead: if next non-blank line is a list item at >= root indent or indented continuation
                j = i + 1
                while j < end and not lines[j].strip():
                    j += 1
                if j < end:
                    nm = _LIST_RE.match(lines[j])
                    if nm and stack and len(nm.group(1)) >= stack[0][0]:
                        i = j
                        continue
                break
            lm = _LIST_RE.match(line)
            if lm:
                indent = len(lm.group(1))
                tag = "ul" if lm.group(2) else "ol"
                body = lm.group(4).strip()
                if not stack:
                    open_list(indent, tag)
                    out.append(f"<li>{render_inline(body, chapter_files)}")
                elif indent > stack[-1][0]:
                    open_list(indent, tag)
                    out.append(f"<li>{render_inline(body, chapter_files)}")
                else:
                    close_to(indent, tag)
                    if not stack or indent > stack[-1][0]:
                        open_list(indent, tag)
                        out.append(f"<li>{render_inline(body, chapter_files)}")
                    else:
                        out.append(f"</li><li>{render_inline(body, chapter_files)}")
                i += 1
                continue
            # Indented fenced code block inside list item
            fm = _FENCE_RE.match(line)
            if fm and stack and len(fm.group(1)) > stack[-1][0]:
                lang = fm.group(2)
                base_ind = len(fm.group(1))
                i += 1
                buf = []
                while i < end and not re.match(r"^\s*```\s*$", lines[i]):
                    raw_l = lines[i]
                    buf.append(raw_l[base_ind:] if len(raw_l) >= base_ind and not raw_l[:base_ind].strip() else raw_l)
                    i += 1
                if i < end:
                    i += 1
                out.append(render_code_block(buf, lang))
                continue
            # Continuation line indented under current list item
            lead = len(line) - len(line.lstrip(" "))
            if stack and lead > stack[-1][0] and not _HEADING_RE.match(line) and not _is_table_start(lines, i):
                out.append(f"<br>{render_inline(line.strip(), chapter_files)}")
                i += 1
                continue
            break

        while stack:
            _, t = stack.pop()
            out.append(f"</li></{t}>")
        return i

    render_blocks(0, len(lines))
    return "\n".join(out), toc, title_plain
