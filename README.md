# srstorrent

由 Rust 编写的极简、极速 Wayland 原生 BitTorrent 下载工具。类似 Transmission，但更轻量、启动更快、实时跟随系统 GTK 主题。

![srstorrent 截图](screenshot.png)

## 特性

- **极速与轻量**：纯 Wayland + 纯 Rust `tiny-skia` / `ab_glyph` 光栅化渲染，零 GTK/Qt/Cairo/Pango/Fontconfig/GLib 依赖，~28 ms 秒开；最小化到托盘后自动释放 SHM 帧缓冲，后台近零占用。
- **纯 Rust BT 引擎**：基于 `librqbit`，原生支持 Magnet、DHT、uTP、PEX、UPnP、选择性文件下载、断点续传（fastresume）和实时动态限速（含龟速模式）。
- **主题实时跟随**：自动解析 `~/.config/gtk-3.0/colors.css`、`gtk-4.0/colors.css` 与 `settings.ini` 字体，壁纸/主题切换实时生效。
- **顺手交互**：单实例 IPC、拖放 `.torrent`/磁力链、右键菜单、底部详情抽屉（速率曲线 + 文件勾选 + Tracker）、Vim 风格快捷键。

## 快捷键

| 按键 | 功能 |
|---|---|
| `Ctrl+V` | 直接粘贴磁力链接添加任务 |
| `Ctrl+O` / `a` | 打开添加任务弹窗 |
| `j` / `k` / `↑` / `↓` | 切换选中任务 |
| `Space` | 暂停 / 继续选中任务 |
| `i` / 双击 | 展开 / 收起底部详情与文件选择 |
| `o` / `Enter` | 用 `bowu`（或默认文件管理器）打开保存目录 |
| `d` / `Delete` | 移除任务（可选是否删除本地文件） |
| `/` | 聚焦搜索框 |
| `1`–`4` | 切换状态筛选（全部 / 下载中 / 做种 / 已暂停） |
| `Ctrl+,` | 打开偏好设置 |
| `q` / `Ctrl+Q` | 退出 |

## 命令行

```
srstorrent [选项] [磁力链接或 .torrent 文件...]
```

- `--minimized`：启动后直接最小化到系统托盘
- `--config-dir <目录>`：使用独立的配置与会话目录
- `-q`, `--quit`：通知运行中的实例优雅退出
- `-h`, `--help` / `-V`, `--version`

## 许可证

[MIT](LICENSE)

