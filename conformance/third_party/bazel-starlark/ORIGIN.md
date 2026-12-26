# 来源：bazel-starlark

- 上游仓库：https://github.com/bazelbuild/starlark
- 固定提交：`c0af0ea03dc90d3bbc021394b693e6957cc15030`
- 取用目录：`test_suite/testdata/java`、`test_suite/testdata/rust`
- 许可证：Apache-2.0，原文见同目录 `LICENSE`


改编内容：断言模块 `assert.*` 改名为 `testlib.lyk` 里的函数；补文件标记与空入口；分段拆成独立程序；每条改过预期或删过语句的用例在清单的 `changes` 里写明条号与理由。

改编说明：将断言辅助函数统一映射至 `testlib.lyk`，补充 `from __future__ import laylark_0_2` 文件标记与最小入口，并在 `manifest.json` 中逐条记录与上游 Starlark 的规范性差异（参见 `docs/spec/21-starlark-diff.md`）。
