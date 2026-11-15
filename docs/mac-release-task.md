# macOS 打包发布到 GitHub Release（一次性任务）

> 交给 Mac 上的 AI 执行的一次性发布任务。按步骤顺序执行，每步有预期输出和失败分支。完成后按文末格式回报结果。

## 目标

在本机（Mac）构建 Crossfeed 的 macOS 安装包（`.dmg`），并上传到 GitHub 上 **对应版本的 Release**（版本号以 `app/src-tauri/tauri.conf.json` 为准，当前预期是 `0.1.12`）。CI 的 GitHub Actions 目前不可用（billing 限额），这是正常的发布路径；仓库里已有现成脚本 `scripts/mac-release.sh`，**优先使用脚本，不要自己发明构建步骤**。

## 已知环境（不要重复探测）

- 仓库路径：先用 `git rev-parse --show-toplevel` 定位（预期在 `~/Documents/GitHub/crossfeed` 或 OneDrive 同步目录下）
- 发布脚本：`scripts/mac-release.sh`（已提交在 main 上，含完整配方与工具链规避说明）
- 配方要点（脚本已内置，仅供理解）：`npm run build` → **plain cargo** 编译（`tauri build` 的 cargo 调用会触发 Xcode-beta 的 LINKEDIT/dyld bug，绝不能用）→ `npx tauri bundle --bundles dmg`
- GitHub 仓库：`JzHnGA/crossfeed`（私有），Release 页面即 `https://github.com/JzHnGA/crossfeed/releases`
- v0.1.12 的 Release 已存在（Windows 安装包已上传），本次任务是**把 macOS dmg 追加进去**

## 前置检查

```bash
for t in cargo node gh python3; do command -v $t || echo "MISSING: $t"; done
gh auth status
git status --short | grep -v '^??' | head
```

预期：四个工具都有路径；`gh auth status` 显示已登录；工作区无未提交的跟踪文件修改（有的话先向用户确认再决定是否提交）。

- `gh` 缺失 → `brew install gh && gh auth login` 后重试
- 工作区有未提交修改 → **停下来回报用户**，不要替用户决定提交内容

## 执行

```bash
cd "$(git rev-parse --show-toplevel)"
git pull
bash scripts/mac-release.sh
```

预期输出（关键行）：

```
== building v0.1.12 ==
...
Finished release profile [optimized]
Running bundle...
Finished 1 bundle at:
  .../target/aarch64-apple-darwin/release/bundle/dmg/Crossfeed_0.1.12_aarch64.dmg
== uploading Crossfeed_0.1.12_aarch64.dmg to release v0.1.12 ==
done: https://github.com/JzHnGA/crossfeed/releases/tag/v0.1.12
```

构建耗时约 2–15 分钟（依赖未编译过时更久），期间不要中断。

## 验证（必须做）

```bash
gh release view v0.1.12 --json assets --jq '.assets[].name'
hdiutil attach -nobrowse -readonly "$(git rev-parse --show-toplevel)/target/aarch64-apple-darwin/release/bundle/dmg/Crossfeed_0.1.12_aarch64.dmg" && hdiutil detach /Volumes/Crossfeed*
```

预期：资产列表里同时有 `Crossfeed_0.1.12_x64-setup.exe` 和 `Crossfeed_0.1.12_aarch64.dmg`；dmg 能正常挂载出 Crossfeed.app。

## 失败分支

### A. 脚本中途报错退出

看最后 30 行输出定位，按报错对应处理：

1. **`error[E0463]: can't find crate for …`（proc-macro）** → 脚本已自动清理损坏的 dylib 并提示重跑：**原样再跑一次 `bash scripts/mac-release.sh`**
2. **`missing …dmg — build failed`** → bundle 阶段失败；检查是否手贱用了 `tauri build`（应只用脚本）；确认 `.cargo/config.toml` 里没有 `rustflags` 链接参数（有则删除再跑）
3. **`gh release view/create` 权限或 404** → `gh auth login` 重新登录；确认仓库可见性
4. **tag 已存在但指向与本地 HEAD 不同的提交**（release create 报 "already exists" 且 commit 不符）→ **不要移动 tag**；改用追加模式：`gh release upload v0.1.12 <dmg路径> --clobber`，并在回报中说明版本号与 tag 不一致的情况
5. **网络超时/上传失败** → 直接重跑脚本（已存在同名资产时 `--clobber` 会覆盖）

### B. dmg 挂载验证失败（损坏的镜像）

删除后重跑构建（`rm` 该 dmg 后重新执行脚本）；仍失败则回报，不要上传损坏文件。

## 收尾与回报格式

完成后向用户回报（不要夸大，如实写）：

```
macOS 发布结果:
- 版本/Tag: v0.1.12（tauri.conf 版本: …）
- 构建: 成功 / 失败（关键报错一行）
- dmg 挂载验证: 通过 / 失败
- Release 资产: Crossfeed_0.1.12_aarch64.dmg (… MB) 已上传 / 未上传
- 遇到的坑与解决: …
```
