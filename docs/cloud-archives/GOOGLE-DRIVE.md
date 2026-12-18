# Google Drive 游戏归档：桌面 Picker 与实现边界

正式版由[发布者配置 OAuth](PUBLISHER.md)；普通用户不需要创建项目或设置环境变量。

此入口不使用存档备份的 Google 登记、授权或 `appDataFolder`。发布构建需要独立的
桌面 OAuth 客户端，配置 `MALTORIA_GOOGLE_ARCHIVE_CLIENT_ID`
和 `MALTORIA_GOOGLE_ARCHIVE_DESKTOP_SECRET`，并启用 Google Drive API。
它们是桌面应用登记参数，不是用户访问或刷新令牌。不要把用户令牌存进项目或设置。
缺少归档登记，或归档客户端 ID 与已配置的备份客户端 ID 相同，入口会拒绝启动。
实际 Google 项目及桌面回跳必须另用测试账户试验，合成夹具不能证明发布登记可用。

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
