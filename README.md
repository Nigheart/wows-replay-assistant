<p align="center"><img src="src/local-web/desk/assets/branding/wbr-mark.svg" width="76" alt=""></p>
<h1 align="center">战舰复盘助手</h1>
<p align="center">WoWS Replay Assistant<br>Windows x64 本地回放库、战报与战术复盘</p>
<p align="center"><a href="https://github.com/Nigheart/wows-replay-assistant/releases">下载测试版</a>　｜　<a href="src/validation/portable.txt">使用说明</a>　｜　<a href="BUILD.md">从源码构建</a>　｜　<a href="https://github.com/Nigheart/wows-replay-assistant/issues">反馈问题</a></p>

打完一局后，直接在桌面查看伤害、击沉、基础经验和队内排名。想知道胜负在哪里发生了变化，可以从回放库进入战术复盘，沿时间轴查看舰船位置、比分和关键事件。

![今日战绩页面，使用虚构示例数据](docs/daily-demo.png)

*公开测试版运行截图，使用虚构对局演示。*

## 开始使用

1. 在 [Releases](https://github.com/Nigheart/wows-replay-assistant/releases) 中选择 Windows 资产 **WBR-Local-D数字.zip**。保留原文件名，完整解压到可写的新目录，双击 **wbr-local.exe**。
2. 选择游戏的 **replays** 文件夹。支持直接存放回放，也支持插件按版本建立的子目录。初次建议选「全部备份」，先核对可用磁盘空间。游戏清理旧回放时，助手已完成的独立副本仍会保留。
3. 开启自动快速摘要，保存并进入回放库。双击已结算的对局打开战报。点击闪电按钮提交完整解析，缺少数据包时可确认下载。
4. 关闭浏览器后，桌面提醒和目录扫描仍可运行。双击任务栏托盘图标重新打开页面，右键退出应用。

## 你可以查看什么

| 页面 | 用途 |
| --- | --- |
| 回放库 | 按舰船、版本、模式等筛选，管理收藏、备注和备份 |
| 今日战绩 | 按开战日期、记录者与模式统计，点击趋势柱回看某一场 |
| 快速战报 | 查看个人表现、双方战绩、伤害交互及可用的结算项目 |
| 战术复盘 | 暂停、变速、跳转事件，结合图层查看回放中可观测的信息 |
| 数据管理 | 按构建号管理完整解析依赖的游戏数据，旧包由用户决定是否保留 |

## 测试版限制

- D29 和纯源码构建不含游戏美术资源。D30 完整包已将舰影、勋带、图标和地形图嵌入程序，无需下载素材。完整解析仍需对应版本的游戏数据。
- 快速战报依赖对应版本的字段表和完整结算。过旧版本、提前退出或被截断的回放可能只有基础信息。未结算场次不计入胜率。
- 本地统计以记录者昵称分组。不同区服的同名记录者可能合并。独占全屏下的弹窗显示尚未验证。
- 从 D38 起启用备份会在备份目录建立独立回放库。请同时保留原档目录 `WBR-Backups` 和索引、标记、解析结果所在的 `WBR-Library`。默认备份位置在程序旁的 `data/backups`，删除旧程序前务必核对当前回放库位置。
- 升级时先退出旧版托盘。首次迁移会合并相同备份目录的同级旧版库，保留原库并核验已有文件。之后只核对变化，必要时在「数据管理」运行「完整性检查」。新解压的程序也可从设置中选择原备份根目录。

## 隐私与联网

回放与分析结果在本机处理。浏览器只连接本机服务。应用会访问 GitHub 检查程序更新和游戏数据，确认程序更新后才下载安装。设置环境变量 WBR_OFFLINE=1 可关闭联网。离线完整解析需要本机已有匹配数据。

提交问题时请说明程序版本、游戏构建号、操作步骤和报错，遮挡玩家昵称、账号标识与本机路径。请勿公开上传原始回放、数据库和日志。

## 许可

自有代码采用 [MIT](LICENSE)。感谢 [wows-toolkit](https://github.com/landaire/wows-toolkit) 和 [wows-replay-data](https://github.com/landaire/wows-replay-data)。详见[第三方说明](THIRD_PARTY.md)。本项目是非官方社区工具。
