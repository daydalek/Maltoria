# Google Drive 与 OneDrive 存档备份

正式发布由[维护者统一配置 OAuth](../cloud-archives/PUBLISHER.md)。环境变量不是玩家安装步骤。

## 范围和验收

1. 沿用“存档管理 → 外部备份”的预览、确认上传、设备历史和导入流程；保留本地目录、WebDAV 和现有存档格式。
2. 两个提供方均使用系统浏览器、授权码 + PKCE、随机 state、临时回环回调。仅请求应用专属存档空间。登录凭据只在内存中；离开面板或点击忘记时结束会话。已明确确认的传输可完成，不能恢复已关闭的登录界面。
3. 浏览、预览、发布、核对、导入均经过同一套不可变远端协议。验证大小、SHA-256 和发布顺序。不会把云盘当成实时同步文件夹，也不会直接写回游戏目录。
4. 先过 Linux、macOS 自动验证，再用两个服务各自的**测试账户和合成存档**进行人工验收。没有生产 OAuth 注册配置、没有真实服务验收时，本功能不能算作公开发行完成。

## 提供方和权限

| 提供方 | 授权 | 存储位置 |
| --- | --- | --- |
| Google Drive | `https://www.googleapis.com/auth/drive.appdata` | 隐藏的 `appDataFolder`。逻辑键映射到只新增的对象文件，校验重复项；对象通过可预分配 ID 创建 |
| OneDrive 个人版 | `Files.ReadWrite.AppFolder`、`offline_access` | Graph `/me/drive/special/approot` 下的应用目录。用随机后缀的物理文件和不覆盖的冲突策略；数据按摘要前缀分目录。不同内容决不默默覆盖 |

Google 的 [应用数据目录](https://developers.google.com/workspace/drive/api/guides/appdata)、[桌面应用授权](https://developers.google.com/identity/protocols/oauth2/native-app) 和 [上传](https://developers.google.com/workspace/drive/api/guides/manage-uploads)；
微软的 [应用目录](https://learn.microsoft.com/en-us/graph/onedrive-sharepoint-appfolder)、[回调地址规则](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url)、[权限](https://learn.microsoft.com/en-us/onedrive/developer/rest-api/concepts/permissions_reference?view=odsp-graph-online) 和 [下载](https://learn.microsoft.com/en-us/graph/api/driveitem-get-content?view=graph-rest-1.0)。

- 刷新授权令牌后重新验证账户绑定。两种提供方之间不共享账户或令牌。
- 两个协议都不授予普通云盘的读写权限；不支持 OneDrive 工作/学校账号，不自动抬高权限。
- 受信任的 Graph 文件下载地址单独请求，不将 Bearer 凭据转发给内容 CDN，不自动跟随重定向。
- 对节流/网络失败，完成的常规数据对象会在下次显式重试时核对和复用；不以覆盖、跳过验证或把 401/403 当作文件不存在来“恢复”。
- 云盘端的备份没有应用级加密；账号所有者和云盘服务可能读取、删除或替换内容。Maltoria 不自动删除云端备份。令牌与授权码不写入备份、配置或日志。

## 应用注册及发布配置

**不要把个人令牌、测试账户口令或服务端 OAuth secret 放进源代码、构建日志或聊天。** 缺少相应 OAuth 客户端配置时，界面会明确提示，不伪装已启用。

- **Google**：为 Maltoria 创建 Google Cloud OAuth 项目，启用 Google Drive API，配置同意页、测试账户和范围，创建 **Desktop app** 客户端。设置 `MALTORIA_GOOGLE_DRIVE_CLIENT_ID` 与该桌面客户端的 `MALTORIA_GOOGLE_DRIVE_DESKTOP_SECRET`。桌面客户端字段不是能保密的服务端密钥；不要使用 Web application 密钥。Google 回调使用 `http://127.0.0.1:<ephemeral-port>/`。
- **Microsoft**：创建支持个人账号的公共客户端，添加移动与桌面重定向 URI `http://localhost/oauth/maltoria`，设置代理权限 `Files.ReadWrite.AppFolder`，使用 `/consumers`；无需客户端密钥。设置 `MALTORIA_ONEDRIVE_CLIENT_ID`。
- 本地开发可在启动 app 进程时设置这些变量；发布构建可在编译时注入同名构建环境变量（运行时值优先）。保持稳定的官方客户端 ID；相同账户使用不同客户端时会看到不同的应用空间。
- 所有云盘访问由用户在 GPUI 面板显式触发。没有后台备份、自动恢复、首次启动请求或永久登录。

## 发布前真实验收

对每个提供方执行，建议 macOS 与 Linux 分别做发布和导入端，并再交换方向：

- 初次授权、用户拒绝、取消和关闭面板，再次连接不会复用上次待处理的回调。
- 用 A 账号发布两款合成作品，确认数据和收据顺序，重新发布后复用已验证的块。用 B 账号确认不能看到 A 的历史。
- 独立设备导入，检查版本明细、Unicode 路径与字节；确认不会修改任何已安装游戏。测试刷新、撤销授权后重新登录、网络中途断开后重试；保留只读本地库检查。
- 检查 OneDrive Personal 实际 Graph 路径、冲突策略及 CDN 域名；检查 Google 的 appData 文件、上传与刷新行为。若最小授权不满足，记录准确失败点，不默认启用完整网盘授权。

## 后续：云端游戏包

不要复用备份授权或把目录访问塞入存档协议。游戏库用独立的只读
`ArchiveSource` 取得服务、账号、网盘、对象 ID、版本和长度绑定的文件。
先验证服务端返回的对象版本及 Range、下载校验，再在库所在文件系统内隔离解压并原子提交。
这条路径不在本次发布实现范围内。
