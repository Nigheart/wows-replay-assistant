# 第三方组件与资源范围

项目自有代码使用 MIT 许可。第三方组件保留各自的许可和版权声明。

- [wows-toolkit](https://github.com/landaire/wows-toolkit/tree/6e1973e3c225f2e95859bb7d35968f87d1345466) 提供数据读取、回放解析和世界重建。对应代码采用 MIT 许可，见 src/replay-lite/LICENSE 和上游 LICENSE。
- replay-lite 中的流读取实现沿用上游实现，表及密钥扩展原始来源为 rust-crypto 0.2.36。保留文件头署名及原始许可说明。
- 前端使用 Vue、Lucide、pako。Rust 和前端精确依赖版本见 Cargo.lock、src/local-web/package-lock.json。打包脚本收集依赖目录中的许可文件。
- [wows-replay-data](https://github.com/landaire/wows-replay-data) 提供版本相关字段与游戏参数。编译时会下载相关数据。游戏商标、素材和第三方数据归各自权利人所有，项目代码许可不覆盖这些内容。
- 本项目是非官方社区工具，与 Wargaming 无隶属关系。
