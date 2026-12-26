# 前端复查的四项预期修订

基线输入为 `81b2390` 的 17 个源码文件，原样保留，包括当时写入的注释。
执行以 `manifest.json` 为准。以下四项依据规范
`6dc4a0631aa0b4298c1bfa5cecc7814fc372e469` 更新，均按一基行列计。

| 用例 | 原预期 | 依据 | 现预期 |
| --- | --- | --- | --- |
| f3-body-first | E3-1，5:10 | §3.1.1(4)、§3.1.10 先检查首个迭代源 float | E2-8，5:27 |
| f3-reverse-order | E2-8，5:10 | 同上，先检查首个迭代源 Missing | E3-1，5:25 |
| f4-missing-root | E3-1，6:8 | §1.3.7(4) 禁止给点路径添加类型下标，先于静态根名检查 | E1-5，6:8 |
| f4-bound-root | 成功 | 同上，根名已绑定且分支不执行也不能绕过语法检查 | E1-5，9:8 |

f3-outer-iterable 中迭代源 i 位于 5:21，原判据不变。三个首迭代源前分别有
26、24、20 个 ASCII 字符。此处推导式内部的词法检查次序不改变跨形参的声明顺序。

## 模板诊断

按 §3.1.9、§3.6.3、§5.2.3，先按替换域序号和域内解码后的文本偏移选择违规绑定。
两份单域样例中首目标均在原文 9:38，分别为 GRID 和 DBU。对外诊断均报
E3-12，主位置在原字符串起始引号 9:27。独立测试同时检查名字和锚点，不要求整句措辞。
两次检查复用同一对 ID，合并时只计一次。

```text
python -I -B conformance/tools/run.py conformance/frontend-review/manifest.json --out frontend-results.json
python -I -B conformance/frontend-review/test_template_binding.py -v
```
