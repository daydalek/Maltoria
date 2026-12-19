# 用自己的 Google 账号连接 Drive

Google Drive 是可选功能。不使用云盘时，无需创建项目。要使用时，Maltoria
通过你自己的桌面 OAuth 客户端登录（BYOC），不是让你购买 API Key 或建立服务器。
以下操作**只在你自己的设备和 Google 网站上进行**，不要把 JSON 或令牌发给开发者。

## 第一次设置

1. 用你准备存放游戏或备份的 Google 账号打开
   [Google 的自用模式设置页](https://console.cloud.google.com/auth/overview/personal)。
   选择或新建 **Personal** 项目，而不是 External / Testing。选择
   **Desktop app（桌面应用）**，完成创建后立即下载 JSON 并妥善保存。关闭创建弹窗后，Google 可能不再显示完整的客户端密钥。
   不需要 Web 客户端、服务账号或手动填写回调网址。
2. 在同一个项目中启用 [Google Drive API](https://console.cloud.google.com/apis/library/drive.googleapis.com)。
   要选择游戏压缩包，也启用 [Google Picker API](https://console.cloud.google.com/apis/library/picker.googleapis.com)。
3. 在 Maltoria 的存档外部备份或云端游戏包入口选择 Google Drive，按设置引导
   选择刚下载的桌面客户端 JSON。同一个配置可用于两项功能，但**使用哪项，才授权哪项**。
   首次使用时会打开系统浏览器。使用创建该客户端的账号登录，并确认返回 Maltoria。

| 想做什么 | 同意什么 | 结果 |
| --- | --- | --- |
| 备份、取回存档 | `drive.appdata` | 只访问这个应用在 Drive 中的隐藏备份空间，不读取普通文件。取回备份并不等于覆盖游戏里的存档。 |
| 绑定、下载云端游戏包 | `drive.file` | 在 Google 选择器里点选文件，分卷可多选。Google 的权限允许修改选中的文件，但 Maltoria 的游戏包功能只读取、下载，不移动或删除云端原件。 |

两次登录的会话与令牌分开。默认客户端配置不来自环境变量或发布者；桌面客户端参数
放在系统凭据库，Google 登录令牌不写进配置、迁移包或日志。导入并不会删除你自己
下载的 JSON。如果你希望保留它用于换机，请把它保存在自己控制的安全位置。

## 换机、断开和排错

- **换电脑：**使用原项目、原客户端的 JSON，登录原来的 Google 账号。创建一个新
  Personal 项目不会把旧项目的备份或文件授权搬过来。在换项目、删除项目或取消旧客户端
  之前，先在旧配置下取回备份，并保留一份已核对的离线副本。
- **撤销：**在 Maltoria 忘记本机配置不会删除云端存档或源压缩包，也不等于撤销
  Google 端的同意记录。需要撤销时，请在
  [Google 账号的第三方连接](https://myaccount.google.com/connections)操作；
  同一项目里的两项功能之后都可能需要重新授权。
- **Google 提示账号不匹配：**换回创建该 Personal 应用的账号。把另一个账号加成项目
  编辑者也不等于允许该账号授权。Personal 模式不能切换成公开发布模式。
- **提示 API 未启用：**检查控制台顶部选中的项目是否与导入 JSON 的项目相同；启用
  对应 API 后再试。不要改申请整个 Drive 的权限来解决这个问题。
- **导入被拒绝：**选择创建时下载的桌面应用 JSON。Web 应用凭据、服务账号
  JSON、单独的 API Key、访问令牌和刷新令牌都不是这里需要的文件。
- **Linux 无法保存配置：**需要可用的 `/usr/bin/secret-tool`（Debian/Ubuntu 为
  `libsecret-tools`）和已解锁的桌面 Secret Service 密钥环。macOS 使用系统钥匙串。
  不要把凭据写入普通配置文件作为替代。
- **授权过期或被撤销：**重新连接。Personal 没有 External / Testing 的七天测试令牌
  限制，但授权仍可能由你、Google 或组织管理员撤销。只有本人使用无需 OAuth 验证；
  组织账号仍须遵守管理员的访问策略。

官方说明：[Personal 模式](https://support.google.com/cloud/answer/15544987) ·
[Drive 应用专用数据](https://developers.google.com/workspace/drive/api/guides/appdata) ·
[桌面 Picker](https://developers.google.com/workspace/drive/picker/guides/desktop-mobile-picker) ·
[Drive 授权范围](https://developers.google.com/workspace/drive/api/guides/api-specific-auth)。
