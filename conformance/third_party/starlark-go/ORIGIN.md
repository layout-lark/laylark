# 来源：starlark-go

- 上游仓库：https://github.com/google/starlark-go
- 固定提交：`d911e04ae5514dc526e6f45db140f55134d9de14`
- 取用目录：`starlark/testdata`
- 许可证：BSD-3-Clause，原文见同目录 `LICENSE`


改编内容：断言模块 `assert.*` 改名为 `testlib.lyk` 里的函数；补文件标记与空入口；分段拆成独立程序；每条改过预期或删过语句的用例在清单的 `changes` 里写明条号与理由。

改编说明：将断言辅助函数统一映射至 `testlib.lyk`，补充 `from __future__ import laylark_0_2` 文件标记与最小入口，并在 `manifest.json` 中逐条记录与上游 Starlark 的规范性差异（参见 `docs/spec/21-starlark-diff.md`）。
