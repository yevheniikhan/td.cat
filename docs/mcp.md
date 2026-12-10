# MCP-сервер

`tdcat mcp` запускає сервер Model Context Protocol поверх stdio (JSON-RPC 2.0, одне повідомлення на
рядок, протокол `2025-06-18`). Сервер підтримує `initialize`, `ping`, `tools/list`, `tools/call`.

## Підключення

**Claude Desktop** (`%APPDATA%\Claude\claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "tdcat": { "command": "C:\\Program Files\\td.cat\\tdcat.exe", "args": ["mcp"] }
  }
}
```

**Claude Code**:

```powershell
claude mcp add tdcat -- "C:\Program Files\td.cat\tdcat.exe" mcp
```

Сервер використовує ту саму базу (`%APPDATA%\td.cat\tdcat.db`) і налаштування, що й інтерфейс: TM,
глосарії, політика лапок, мовна пара.

## Інструменти

| Інструмент | Аргументи | Результат |
|---|---|---|
| `open_document` | `path`, `src_lang?`, `tgt_lang?` | статистика, перевикористано з попередньої версії, вставлено з TM, коміт |
| `get_segments` | `offset?`, `limit?` (50), `only_untranslated?` (true) | сегменти з тегами, значення тегів (`b`, `link`, `img`…), тип блоку, оцінка TM |
| `translate_segment` | `segment_id`, `text` | перевірка тегів |
| `translate_batch` | `items: [{segment_id, text}]` | перевірки по кожному |
| `set_status` | `segment_id`, `status` | reviewed/approved поповнюють TM |
| `tm_lookup` | `text`, `threshold?` | збіги 0–101 |
| `glossary_lookup` | `text` | терміни обраних глосаріїв |
| `verify` | | звіт QA (JSON) |
| `rebuild` | `output?` | шлях до зібраного файлу й дані підгонки |
| `export_cat` | `format`, `output` | XLIFF 2.0, SDLXLIFF, двомовний DOCX, IR |
| `import_cat` | `path` | оновлено, невідомі ID, помилки тегів |
| `save_project` | `path` | проєкт `*.tdcat.json` |

## Типовий діалог

> Відкрий `D:\reports\annual.docx`, переклади українською з глосарієм лісової термінології, перевір і збери.

Claude викликає `open_document` → `get_segments` → `glossary_lookup` → `translate_batch` (пакетами,
зберігаючи кожен `<g id>` і `<x id>`) → `verify` → за потреби виправляє сегменти → `rebuild`.

Стилі, координати й сам файл до моделі не потрапляють: вона бачить лише текст сегментів з тегами.
