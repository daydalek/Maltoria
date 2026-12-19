# Google Drive 游戏归档：桌面 Picker 与实现边界

正式版默认使用[自己的 Google 桌面 OAuth 客户端（BYOC）](GOOGLE-BYOC.md)。
配置可与存档备份共用，但 Picker **只申请** `drive.file`，
不使用备份令牌或 `appDataFolder`。发布者不提供 Google 凭据。用户在本机选择桌面
客户端 JSON 后通过系统浏览器授权；不要使用 Web 客户端密钥或手动粘贴令牌。
需在真实 Personal 项目验证授权、回跳和文件读取；合成夹具不能代替这一步。

1. 用系统浏览器打开 [官方桌面 Picker 授权流程](https://developers.google.com/workspace/drive/picker/guides/desktop-mobile-picker)。
   请求仅包含 `drive.file`，开启 `trigger_onepick`、同意提示和多选，
   通过只绑定 127.0.0.1 的动态端口回跳并检查 state、S256 PKCE。
2. 只接受此次 Picker 回调的 1–64 个独立文件 ID。回调的文件顺序保留给应用核对；
   不能把回调顺序当作分卷的权威顺序。目录、快捷方式和 Workspace 文档
   不是可下载的普通归档文件；不会为访问目录的所有后代而升级到整盘权限。
3. 根据授权账户的 Drive permissionId、文件的空间/共享盘、ID、headRevisionId、
   长度及 SHA-256 核对每一份归档。会话永不尝试读取未在此次 Picker 选择的文件。
   退出后重选同一作品的文件，只有绑定与原来逐项相符才可恢复；名称不是身份。
4. 按不超过 4 MiB 范围读取原始字节，校验状态、Content-Range、总长度、返回长度及编码。
   只有一次请求整份文件时才可接受普通 HTTP 200。下载完成后的整份 SHA-256 是
   解包、发布前必须通过的校验，能拦住读取期间变更导致的混合字节。
   尚未给出可验证 SHA-256 的文件不会进入安装流程。
5. Google 的 [指定历史 blob 下载](https://developers.google.com/workspace/drive/api/guides/manage-downloads#download-blob-file-content-at-an-earlier-version)
   要求修订已标记为 Keep Forever。Maltoria 不会修改用户修订设置开启这个行为，
   而是验证当前内容与已批准归档一致。也不转发授权头到重定向地址。
   归档分卷与解压密码只在本地下载/解包逻辑处理，不会作为 Google API 参数。
