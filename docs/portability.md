# UI 与运行时解耦

两套前端的定位：

- **macOS 应用保持 SwiftUI。** 现有页面、交互和外观继续演进，不被替换。
- **Linux 的主路径是 GPUI（Rust）。** 它通过 `WhiskyBridge` 的协议调用 Swift 应用服务，
  复用 `WhiskyCore` 的业务模型。GPUI 的视觉与交互基准 demo 只维护在本地工作副本中
  （`demos/gpui-demo`，未纳入版本控制），仓库里没有它的副本。

（早期的实验性 `SwiftCrossUI` 原型已从仓库清理。）

分层边界：

```text
SwiftUI / Combine            GPUI / Rust（Linux 主路径）
LibraryModel.consume(event)  WhiskyBridgeProtocol → 应用服务
             │                        │
             └──── LibraryRuntime.events() / WhiskyBridge 协议事件流
                          │
               LibraryRuntimeController
                 WhiskyCore / Foundation
                          │
                 LibraryRuntimeDriver
                          │
             WineLibraryRuntimeDriver / WhiskyKit
               Program / Steam / GameActivityTracker
```


## 已接入生产入口的共享代码

`WhiskyCore` 是独立 Swift 6 包，依赖图只有 Swift 标准库和 Foundation。
它的 manifest 支持 SwiftPM 的各个平台；平台可用性由实际构建和运行分别确认。
macOS 的最低部署版本设为 13，以覆盖使用的 Swift 并发运行时；Linux 测试使用 Swift 6.0。

| 代码 | macOS SwiftUI 应用的实际消费者 |
| --- | --- |
| `LibraryEntry` / `LibrarySourceID` / `LibraryCatalogue.merge` | 固定程序、Steam 和目录游戏数据源 |
| `FolderGameLibrary` / `LibraryVisibility` | 游戏目录扫描、显示控制、运行文件记录 |
| `LibraryOrdering` / `LibrarySort` | `LibraryModel.sorted` |
| `LibraryLaunchSnapshot` / `LibraryEntryState` | `LibraryModel.state(for:)` |
| `LibraryRuntime` / `LibraryRuntimeController` | 异步启动、取消、超时、进程确认与结果事件 |
| `LibraryRuntimeDriver` / `GameActivityObservation` / `LaunchResult` | WhiskyKit 的 Wine 适配器 |
| `LibraryCoverGrid` | 现有封面排布和缓存 |
| `GameMetadata` / `GameMetadataSearch` / `FolderGameMatching` | 现有元数据提供者、搜索和自动匹配 |
| `LauncherType` / 检测规则 | 现有启动器检测和 Wine 配置扩展 |
| `ExecutablePicker` / `resolveExecutable` | 异步选取 EXE 并保存映射 |
| `ClipboardPreflight` / `ClipboardAccess` | 启动前策略判断和版本匹配清理，macOS 提供剪贴板与对话框适配 |
| `TerminalLaunching` / `ProgramUserInteraction` | macOS 终端交接、启动模式与错误提示适配 |
| `ArtworkProviding` / `ArtworkAsset` | 原生图标缓存输出编码图片与颜色值 |
| `IconPalette` / `ArtworkPixels` | 主色提取、环境模糊和缩略图像素运算 |
| `GameActivity` / 事务方法 / `GameActivityClock` | 存储入口、会话跟踪、评分和最近游玩排序 |
| `ProcessIdentityProviding` / `ActivityFileLocking` | 可注入的 macOS 进程身份与文件锁适配 |
| `LibraryDiscovery` / `LibraryContentProviding` | 内容服务负责发现提交、记录读取、可见性和容器迁移 |

GPUI 不直接读取这些 Swift 类型：它通过 `WhiskyBridge` 的协议拿到同一份业务数据，
协议载荷与 `WhiskyCore` 的模型一一对应。因此共享层的新增能力先落在 Core，再由 Swift 应用服务暴露。

`WhiskyKit/WhiskyCore.swift` 用公开类型别名保持原有调用 API。运行时扩展继续放在
WhiskyKit，包括启动器环境配置、跨容器迁移中的程序设置和元数据文件复制。
`Bottle` 和 `Program` 的观察适配使用 Combine。

`MacOSLibraryServices.swift` 负责 `NSOpenPanel` 和 Shift 键读取。
`LibraryModel` 通过构造参数接收文件选择器和启动模式读取器；文件对话框允许异步完成。
选择成功后重新读取当前目录配置，保留对话框等待期间发生的更改。
同一条目的选择请求合并为一个任务，确认游戏进程后继续沿用现有生命周期跟踪。

原生应用继续使用现有 SwiftUI 页面；窗口外观按实际对照检查确认。`LibraryModel` 的程序启动任务、超时、Steam 订阅和进程状态管理
已迁入共享控制器与平台驱动。UI 层负责 EXE 对话框、启动模式输入、本地化和 toast。
`MacOSLibraryServices` 的组合入口注入应用级运行时和 `AppSteamClientDriver`，保留 Steam 下载监控的生命周期钩子。
页面观察任务可以结束，应用级程序启动服务继续持有当前请求。

## 可复现验证

```sh
swift test --package-path WhiskyCore
swift package dump-package --package-path WhiskyCore > /tmp/whisky-core-package.json
swift scripts/check-portability-boundaries.swift /tmp/whisky-core-package.json
swift test --package-path WhiskyKit \
  --filter 'Library|FolderGame|GameMetadata|GameCover|Launcher|GameActivity|Presentation'

docker run --rm \
  --mount type=bind,source="$PWD/WhiskyCore",target=/source,readonly \
  swift:6.0-noble \
  swift test --package-path /source --scratch-path /tmp/whisky-core-build
```

共享核心的测试覆盖排序与启动状态优先级、容器隔离、条目身份、混合封面排布、
中日文标题匹配、旧版目录 JSON、离线目录、Steam 目录排除、符号链接排除，
以及异步文件选择的缓存、取消、文件验证和并发配置更新。

## 运行时事件契约

- `LibraryLaunchRequest` 携带条目、可选 EXE 和显式启动模式。容器 URL 使用数据源发布的同一身份。
- `LibraryRuntimeDriverSnapshot.revision` 在每次驱动发布时单调递增。控制器丢弃延迟的旧快照，
  每次活动观察按其身份处理退出，保留探测失败时的运行状态。
- 每个 `events()` 调用取得独立队列，并首先收到当前状态。结果和失败事件按顺序交付，
  任一消费者取消后释放自己的订阅；其他消费者继续接收事件。
- 程序请求具有独立 UUID 和超时任务。开始回调只作用于当前请求，进程确认后撤销等待超时；
  超时、取消和容器移除会使该请求的后续回调失效。
- `stopTracking()` 结束 UI 侧 Steam 轮询；应用级活动跟踪继续运行。
- Core 的控制器负责状态转换，Wine 驱动负责真实副作用。驱动内部的 Combine 类型保留在 WhiskyKit。

## 宿主服务与图片边界

剪贴板策略与判断结果移入 Core。`ClipboardAccess` 提供内容类型、大小、预览与版本快照，
`ClipboardPreflight` 统一处理阈值、启动器策略和用户决定；清理操作检查快照版本，保留等待期间替换的内容。
同步提示接口接入现有 macOS 启动入口，异步提示接口支持未来的工具包对话框。
`MacOSProgramInteraction` 集中 Shift 键、剪贴板提示和启动错误对话框，`Program` 通过接口调用它。

终端脚本生成移入 Core，原生前缀准备与临时文件跟踪继续由 WhiskyKit 承担。
`MacOSTerminalLauncher` 执行选定终端的 AppleScript；脚本路径经过 shell 与 AppleScript 两层转义。
适配测试使用包含空格、引号、反斜杠和 shell 特殊字符的文件名，执行提取的 shell 命令验证字面路径。

`ArtworkAsset` 传递编码图片与颜色值。macOS 的 `IconCache` 使用 ImageIO 和 PE 图标管线生成有尺寸上限的 PNG，
缓存键包含源文件指纹；文件替换回归验证内存缓存随源更新。其他平台的 `FileArtworkProvider` 读取现有图片文件。
Core 保持 Foundation 依赖；主色、三轮模糊和透明度加权缩略图运算使用纯像素值。

编码输入上限为 16 MiB，解码前检查尺寸与 4 Mi 像素预算，目标缩略图最长边上限为 1024。
头部检查参考 [PNG 规范](https://www.w3.org/TR/png/) 和 [WebP 格式规范](https://www.rfc-editor.org/rfc/rfc9649.html)，
负责提前限定分配预算；完整格式校验由各平台解码器承担。

## 活动事务与宿主身份

`GameActivity`、所有者、样本令牌、记录结果和 `GameActivityClock` 已迁入 Core。
所有权交接、样本序列去重、退出时间单调更新、评分校验和历史复制使用共享值事务。
生产 `GameActivityStore` 在持锁期间调用这些方法，继续沿用现有 SHA256 文件名、JSON 字段与原子持久化流程。
历史复制保留目标记录的活动所有者、世代和最后样本令牌，后续观察可以继续提交。
WhiskyKit 的公开类型别名和 macOS 所有者初始化扩展承接原有调用入口。

`ProcessIdentityProviding` 提供当前进程身份和存活查询，出生标记按宿主约定解释。
macOS 实现保留 `proc_pidinfo` 的微秒时间标记与 `kill(pid, 0)` 探测；PID 复用由完整身份判断。
`ActivityFileLocking` 定义同步独占临界区，macOS 实现集中 `open`、`flock`、`close` 与目录创建。
存储构造器注入两个宿主服务，省略身份参数的所有权请求使用注入提供者的当前身份。
Core 的评分错误具有独立类型，macOS 存储入口将其映射为原有 Cocoa 校验错误。

Core 继续保持 Foundation 依赖。活动文件的定位、原子写入和通知仍由 WhiskyKit 提供。

## 内容服务与视图模型

`LibraryModel` 通过 `LibraryContentProviding` 请求目录发现、扫描结果提交、活动记录、可见性变更与条目迁移。
`WineLibraryContentService` 实现容器固定程序、程序设置、元数据与活动文件的交接；
`MacOSLibraryServices` 在组合入口注入容器解析器。视图模型保留 Combine 观察、展示排序、错误提示和请求代次管理。
目录发现结果返回后，视图模型先核验请求代次，再调用内容服务提交派生状态。

`LibraryDiscovery.scan` 是共享扫描用例。其值快照携带条目、容器身份和扫描后的目录索引；
提交规则核对根目录、指派目录和排除项，保留等待期间更新的 EXE 映射与待匹配项。
`LibraryModel` 的直接活动存储、元数据复制、Steam 枚举与程序迁移实现已移至服务边界。

`check-portability-boundaries.swift` 使用 SwiftPM 的实际 manifest 输出核对 Core 的外部包依赖，
并检查共享源码的框架导入。

Steam 的 VDF 解析、应用清单、目录发现与缓存图片选择已迁入共享 Core，WhiskyKit 保留公开类型别名和运行时扩展。
`LibraryStorageLayout` 统一原版 SHA256 文件键；Core 的文件读取与原生存储共享这些定位规则。
