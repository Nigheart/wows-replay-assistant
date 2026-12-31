# Windows x64 构建指南

使用 Git、PowerShell、Visual Studio 2022 C++ 桌面开发工具和 Windows 10/11 SDK、Rust 1.97.1 MSVC、Node.js 24 和 Python 3.11。首次构建需要访问 GitHub、crates.io 和 npm。建议将项目放在较短的可写路径下。

在项目根目录运行以下 PowerShell 命令。任一步失败时，请先处理对应错误。

~~~powershell
git init third_party/wows-toolkit
git -C third_party/wows-toolkit fetch --depth=1 https://github.com/landaire/wows-toolkit.git 6e1973e3c225f2e95859bb7d35968f87d1345466
git -C third_party/wows-toolkit -c core.longpaths=true checkout --detach 6e1973e3c225f2e95859bb7d35968f87d1345466
npm.cmd ci --prefix src/local-web
npm.cmd run build --prefix src/local-web
python -X utf8 src/validation/prepare.py
cargo test --release --locked -p replay-lite -p wbr-local
cargo build --release --locked --workspace --bins
# 仅在编译前已准备齐本机素材时执行下行
python -X utf8 src/validation/portable.py
~~~

前端由 Rust 编译时嵌入。修改界面后先重建前端再编译程序。prepare.py 从上游获取并核对字段表、游戏参数、简中及日文词条，在 game-data 下生成轻量字典。校验失败时请核对上游，保留失败信息，勿直接替换锁定值。生成物和工具包不提交。

完成后在 dist 下找到 WBR-Local-D数字.zip。D30 完整包在 cargo build 前需将本机素材放到 game-data/icons 和 game-data/terrain，路径见 src/local-app/build.rs。素材不入库。打包时校验 EXE 内的路径与内容摘要，缺失或变更时停止。更新素材需审核内容并同步 src/local-app/src/assets.rs 的基准摘要。无素材时可编译和测试源码，公开 CI 不生成发行包。测试更新请使用独立临时目录和回放副本。GitHub Release 的版本标签使用 v0.1.0-beta.1 形式，资产文件名中的内部构建号来自 src/local-app/product.json，每次发布须递增。

本地回放冒烟可用以下命令，仅输出摘要数字与状态。

~~~powershell
cargo run --release --locked -p replay-lite --example check -- "sample.wowsreplay"
~~~

## 双源发布

每个交付批次使用递增构建号和唯一标签。维护者执行以下流程，源码 CI 不持有发布密钥。

1. 按上文构建，运行 node src/validation/search.mjs 及相关测试，核验素材、发布清单及 ZIP 内各文件。提交并推送 main，核对远端提交号，等待该提交的 Windows x64 工作流成功。
2. 在该提交上建立 GitHub Release 草稿，沿用 Beta 预发布渠道。上传 WBR-Local-D数字.zip，确认大小和 SHA-256 后公开，验证实际下载。
3. 在授权发布机使用镜像同步工具调用 src/validation/sign-mirror.ps1。校验 GitHub 发布信息后签发清单，先上传同一 ZIP，再原子切换 latest.json。保留上一份有效清单和旧包。签名清单有效期为 120 天，过期前需要续签。
4. 运行 python -X utf8 src/validation/dual-source.py 验证断开、超时、慢速切换和签名校验。核对两端版本、大小和摘要。任一来源失败须补齐或回退并如实记录，禁止用不同内容覆盖已发布构建。
