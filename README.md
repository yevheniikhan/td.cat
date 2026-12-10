<p align="center">
  <img src="assets/icon.png" width="112" alt="td.cat logo">
</p>

<h1 align="center">td.cat</h1>

<p align="center">
  <b>Перекладач PDF, DOCX і PPTX зі збереженням верстки та CAT-ядром.</b><br>
  Layout-preserving CAT translator for PDF, DOCX and PPTX. Rust, Windows, one folder, no Python.
</p>

<p align="center">
  <a href="https://github.com/yevheniikhan/td.cat/actions/workflows/ci.yml"><img src="https://github.com/yevheniikhan/td.cat/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/yevheniikhan/td.cat/releases"><img src="https://img.shields.io/github/v/release/yevheniikhan/td.cat?include_prereleases&label=Windows%20x64" alt="Release"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-166534" alt="License">
  <img src="https://img.shields.io/badge/rust-1.95%2B-orange" alt="Rust 1.95+">
</p>

<p align="center"><img src="docs/img/gui-pdf.png" width="900" alt="td.cat: прев'ю PDF, сітка сегментів, редактор, інспектор блоку"></p>

**td.cat** (translate document + computer-assisted translation) перекладає документи так, щоб результат
виглядав як оригінал: ті самі сторінки, кольори, графіка, таблиці, колонтитули. Перекладачі (DeepL,
Gemini, Claude, локальні моделі, Trados чи memoQ) бачать лише текст сегментів з непрозорими тегами;
стилі, координати, лапки, списки й заблоковані блоки належать td.cat і відновлюються при збиранні.

Програма реалізує технічну концепцію «PDF/DOCX/PPTX-перекладач» (грудень 2026): спільний проміжний
формат (IR), overlay для PDF, CAT-функціонал, глосарії, версіонування IR, MCP-сервер і застосунок на
Rust для Windows. Що вже працює, а що в дорожній карті, чесно розписано нижче.

<p align="center"><img src="docs/img/pdf-overlay.png" width="900" alt="PDF до і після: графіка, кольори й позиції незмінні"></p>

## Зміст

- [Можливості](#можливості)
- [Встановлення на Windows](#встановлення-на-windows)
- [Швидкий старт](#швидкий-старт)
- [Провайдери перекладу](#провайдери-перекладу)
- [Робота з Trados і memoQ](#робота-з-trados-і-memoq)
- [Claude через MCP](#claude-через-mcp)
- [Пам'ять перекладів, глосарії, аудит](#памʼять-перекладів-глосарії-аудит)
- [Контроль якості](#контроль-якості)
- [Архітектура](#архітектура)
- [Збирання з вихідного коду](#збирання-з-вихідного-коду)
- [Обмеження й дорожня карта](#обмеження-й-дорожня-карта)
- [English summary](#english-summary)

## Можливості

| Що | Як у td.cat 0.1 |
|---|---|
| **PDF (born-digital), режим B** | Overlay: оригінальний PDF лишається, видаляються лише текстові об'єкти перекладених блоків, переклад набирається в ті самі bbox. Векторна графіка, растри, колірні простори й прозорість не перезбираються. |
| Підгонка довжини | Спершу оригінальний кегль у bbox; далі розширення в білий простір (праворуч до межі тексту чи найближчого об'єкта, донизу до наступного блоку чи графіки); далі бінарний пошук кегля, не нижче 85 % оригіналу. Переповнення стає FAIL у QA. |
| Шрифти | Оригінальна гарнітура, якщо встановлена; інакше метрично сумісна заміна з кирилицею (Arial/Liberation Sans/Arimo для Helvetica, Times/Liberation Serif/Tinos, Courier); перевірка покриття гліфів по кожному символу. |
| Класифікація блоків | Повторювані колонтитули → «уточнити», номери сторінок, коди, IBAN, URL, формули (шрифти CMMI/CMSY), повернутий текст (водяні знаки) → «не перекладати»; заголовки за накресленням. Будь-який блок можна перемкнути вручну. |
| **DOCX** | Без Word і LibreOffice. Нормалізація фрагментованих ранів (rsid, proofErr), закладки й коментарі виносяться на межі абзацу. Жирне слово, верхній індекс, гіперпосилання, вставка з рецензування стають парними тегами; табуляції, розриви, зображення, поля, виноски, формули, видалений текст стають одиночними. Колонтитули, виноски, кінцеві виноски, таблиці, текстові поля. Неперекладені частини пакета копіюються байт у байт. |
| **PPTX** | Слайди й нотатки доповідача, заголовки за плейсхолдером, bbox фігур в EMU, `a:br`, поля (номер слайда), `lang` у `a:rPr` змінюється на мову перекладу. |
| Сегментація | Речення за правилами SRX з абревіатурами EN/UK (Fig., e.g., et al., рис., табл., тис.); ніколи не ріже всередині парного тегу. |
| Захист фрагментів | Числа, URL, e-mail, посилання [3, 4], терміни «не перекладати» замінюються непрозорими тегами за один прохід; числа локалізуються (91.4% → 91,4 %). |
| Політика лапок | `preserve`, `target-uk` («…», „…“), `target-uk-02bc` (апостроф U+02BC). QA перевіряє саме обрану політику. |
| **CAT-ядро** | Статуси (не перекладено → перекладено → перевірено → затверджено / відхилено) з відображенням у SDLXLIFF `conf` і XLIFF 2.0 `state`; затверджене й перевірене автоматично потрапляє в TM. |
| Пам'ять перекладів | SQLite FTS5 з триграмами + зважена схожість (слова 60 %, символи 40 %, штрафи за теги й числа); контекстний збіг 101 % як Context Match / ICE. TMX 1.4b імпорт/експорт. |
| Інкрементальність | Нова версія того самого файлу бере переклади незмінених сегментів (101 %, Document Match); рішення користувача щодо блоків зберігаються. |
| Глосарії | SQLite, таксономія категорій (closure table), base/temp, verified/unverified з URL джерела, ревізії, злиття з пріоритетами й звітом конфліктів, CSV/TSV імпорт, TBX експорт для MultiTerm. |
| Версіонування IR | Кожен стан IR є комітом (SHA-256 канонічного JSON) з батьком; IR можна вивантажити як XML або JSON. |
| Аудит | Журнал подій лише на додавання (тригери забороняють UPDATE/DELETE) на хеш-ланцюгу SHA-256, перевірка цілісності. |
| QA | Жорсткі гейти й м'які перевірки (див. нижче), звіт JSON і HTML. |
| Інтерфейс | egui/wgpu: прев'ю сторінки PDF з підсвіткою блоків і вибором блоку кліком, сітка сегментів, редактор з тегами `{1}…{/1}`, інспектор, збіги TM, терміни, історія сегмента, менеджер глосаріїв, звіт QA, журнал аудиту. Українська й англійська мови інтерфейсу, перетягування файлів. |
| CLI і MCP | Усе, що є в інтерфейсі, доступне з командного рядка та для Claude Desktop / Claude Code через MCP. |

<p align="center"><img src="docs/img/docx.png" width="820" alt="DOCX: жирний і курсив усередині речення, таблиця, колонтитул, лапки за політикою target-uk"></p>
<p align="center"><img src="docs/img/pptx.png" width="820" alt="PPTX: заголовок, маркований список з рівнями, курсив, текстове поле"></p>

## Встановлення на Windows

1. Завантажте `td.cat-<версія>-windows-x64.zip` зі сторінки [Releases](https://github.com/yevheniikhan/td.cat/releases).
2. Розпакуйте в будь-яку теку, наприклад `C:\Program Files\td.cat`. Усередині:
   - `tdcat-gui.exe`: графічний застосунок;
   - `tdcat.exe`: командний рядок і MCP-сервер;
   - `pdfium.dll`: рушій PDF ([bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries), chromium/8179);
   - `fonts\`: необов'язкова тека для власних шрифтів TTF/OTF.
3. Запустіть `tdcat-gui.exe`. Інсталятор, Python, .NET чи Office не потрібні; Windows 10/11 x64.

Бінарні файли не підписані сертифікатом, тому SmartScreen може попередити при першому запуску
(«Докладніше» → «Виконати в будь-якому разі»). Дані зберігаються в `%APPDATA%\td.cat\`
(`tdcat.db`: TM, глосарії, історія; `settings.json`: налаштування; ключі API там у відкритому вигляді,
тому на спільних комп'ютерах краще задавати їх змінними середовища).

## Швидкий старт

### Інтерфейс

1. **Відкрити** (або перетягнути файл у вікно) PDF, DOCX чи PPTX. td.cat розбирає документ, підтягує
   переклади з попередньої версії та 100 % збіги з TM.
2. Обрати **сценарій** (DeepL, Gemini, Claude, Ollama, OpenAI-сумісний, Pseudo) і за потреби вказати ключ у
   **Налаштуваннях**. Pseudo-переклад подовжує текст на 30 % без жодного API: зручно перевірити верстку.
3. **Перекласти**: переклад усіх порожніх сегментів; **Перекласти виділений**: лише поточного.
4. Редагувати в нижньому редакторі. Теги показано як `{1}жирне{/1}` і `{2/}`: їх треба зберегти.
5. **Зібрати**: результат `назва.uk.pdf|docx|pptx` поруч з оригіналом і звіт QA.

| Клавіші | Дія |
|---|---|
| Ctrl+Enter | Підтвердити переклад і перейти до наступного неперекладеного |
| Ctrl+R | Позначити «перевірено» (сегмент іде в TM) |
| Ctrl+↑ / Ctrl+↓ | Попередній / наступний сегмент |
| Ctrl+1…3 | Вставити збіг TM |
| Ctrl+Shift+S, Ctrl+Insert | Скопіювати джерело |
| Ctrl+S | Зберегти проєкт (`*.tdcat.json`) |

### Командний рядок

```powershell
# структура документа й класифікація блоків
tdcat info report.pdf --blocks

# повний конвеєр: IR → TM → DeepL з глосарієм акаунта → збирання → QA (JSON + HTML)
$env:DEEPL_AUTH_KEY = "…"
tdcat translate report.pdf -p deepl --deepl-glossary <id> --quotes target-uk

# Gemini з моделлю з живого списку
tdcat models gemini
tdcat translate slides.pptx -p gemini:models/<модель>

# локально й офлайн
tdcat translate contract.docx -p ollama:qwen3:14b --glossary 1,3

# Trados / memoQ
tdcat export report.docx -f sdlxliff        # або xliff2, bilingual-docx, ir-xml, ir-json
tdcat import report.docx report.uk.sdlxliff # переклади назад → report.uk.docx + QA

# TM, глосарії, аудит
tdcat tm import memory.tmx --from en --to uk
tdcat glossary create "Ліси" --category "лісове господарство/ДЗЗ"
tdcat glossary import 1 terms.tsv           # src;tgt;verified|unverified;url
tdcat audit --verify
```

`tdcat --help` і `tdcat <команда> --help` показують усі параметри.

## Провайдери перекладу

| Сценарій | Глосарій | Теги | Контекст | Офлайн | Ключ |
|---|---|---|---|---|---|
| `deepl` | глосарій акаунта (ID) + наші терміни «не перекладати» | `tag_handling=xml`, `ignore_tags=x` | сусідні сегменти в `context` | ні | `DEEPL_AUTH_KEY` (ключі `:fx` ідуть на api-free) |
| `gemini[:модель]` | наш, у промпті | так | так | ні | `GEMINI_API_KEY` |
| `claude[:модель]` | наш, у промпті | так | так | ні | `ANTHROPIC_API_KEY` |
| `ollama[:модель]` | наш, у промпті | так | так | **так** | не потрібен |
| `openai[:модель]` | наш, у промпті | так | так | з LM Studio / llama.cpp | `OPENAI_API_KEY` або без ключа |
| `pseudo`, `copy` | ні | так | ні | так | тест верстки й round-trip |

Списки моделей завжди живі (`tdcat models <провайдер>` або ⟳ у налаштуваннях): Gemini через
`models.list` з фільтром `generateContent`, Claude через `/v1/models`, Ollama через `/api/tags`.
Після кожного провайдера td.cat відновлює захищені фрагменти, перевіряє теги, безпечно ремонтує
загублені одиночні теги (зображення ніколи не зникають) і позначає сегменти, які треба уточнити.

## Робота з Trados і memoQ

- **SDLXLIFF** для Trados Studio: теги з `tag-defs`, `sdl:seg` з `conf`, `origin`, `percent`,
  `text-match="SourceAndTarget"` для контекстних збігів і `locked` для 100 %. Публічної схеми RWS немає,
  тому генератор зроблено за реальними файлами; перевірте на своїй інсталяції Trados.
- **XLIFF 2.0** для memoQ, Phrase, OmegaT, Smartcat: `<pc>`/`<ph>`, `state` зі статусу сегмента.
- **TMX 1.4b** для обміну пам'яттю (`.sdltm` читається лише через експорт у TMX), **TBX** для MultiTerm.
- **Двомовний DOCX** для рецензування поза CAT.

Глосарій застосовується в передперекладі td.cat до експорту, бо попередній переклад у Trados бере TM,
а MultiTerm лише підказує терміни (концепція, модуль глосаріїв).

## Claude через MCP

`tdcat.exe mcp` запускає сервер Model Context Protocol (stdio, JSON-RPC). Claude читає сегменти з
тегами, пише переклади, сервер перевіряє теги й плейсхолдери та збирає файл.

```json
{
  "mcpServers": {
    "tdcat": { "command": "C:\\Program Files\\td.cat\\tdcat.exe", "args": ["mcp"] }
  }
}
```

Інструменти: `open_document`, `get_segments`, `translate_segment`, `translate_batch`, `set_status`,
`tm_lookup`, `glossary_lookup`, `verify`, `rebuild`, `export_cat`, `import_cat`, `save_project`.
Докладніше: [docs/mcp.md](docs/mcp.md).

## Пам'ять перекладів, глосарії, аудит

- **TM**: кандидати з FTS5 (триграми), оцінка 0–101; показ від 70 %, автовставка 100 % або лише 101 %.
- **Глосарії**: пріоритет злиття «перевизначення документа > явний порядок > глибша категорія >
  verified > свіжіший»; конфлікти видно в інтерфейсі й CLI. Записи тимчасових глосаріїв мають URL
  джерела й статус «неперевірено» і не вважаються еталоном, доки їх не підтвердить людина.
- **Історія**: кожна правка сегмента (`segment_version`), кожне завдання перекладу (`translation_job`)
  з провайдером, глосаріями, комітом IR і хешем результату.

## Контроль якості

| Жорсткі гейти (FAIL) | М'які перевірки (попередження) |
|---|---|
| теги: кількість, ID, вкладеність | неперекладені сегменти |
| заблоковані блоки не змінено | числа джерела й перекладу |
| лапки відповідають політиці | терміни глосарія (зі стемінгом для відмінків) |
| немає порожніх перекладів | співвідношення довжин |
| позиції: текст PDF не виходить за bbox | переклад збігається з джерелом |
| гліфи: шрифт має всі символи | пробіл перед розділовим знаком, подвійний пробіл, суміш латиниці й кирилиці в слові |

## Архітектура

```mermaid
flowchart LR
  A[PDF / DOCX / PPTX] --> P[parse\npdf: PDFium\nooxml: власний XML]
  P --> IR[(IR\nблоки, сегменти,\nстилі, теги)]
  IR --> TM[TM та інкрементальність]
  TM --> PR[провайдер\nDeepL, Gemini, Claude,\nOllama, OpenAI, MCP]
  PR --> V[відновлення плейсхолдерів\nперевірка тегів]
  V --> IR
  IR --> CAT[XLIFF 2.0 / SDLXLIFF / TMX]
  CAT --> IR
  IR --> AS[збирання\nPDF overlay, DOCX, PPTX]
  AS --> QA[QA: гейти + звіт]
  IR --> ST[(SQLite: TM, глосарії,\nкоміти IR, аудит)]
```

| Крейт | Відповідальність |
|---|---|
| `tdcat-ir` | IR: документ, частини, блоки, сегменти, стилі, теги, статуси, канонічний JSON/XML, коміти |
| `tdcat-segment` | інлайн-розмітка й теги, перевірка тегів, захист фрагментів, числа, лапки, сегментація речень |
| `tdcat-ooxml` | DOCX/PPTX ⇄ IR без втрат, двомовний DOCX |
| `tdcat-pdf` | PDFium: розбір, групування, класифікація, overlay, шрифти, підгонка, рендер |
| `tdcat-providers` | DeepL, Gemini, Claude, Ollama, OpenAI-сумісні, pseudo/copy |
| `tdcat-cat` | XLIFF 2.0, SDLXLIFF, TMX |
| `tdcat-store` | SQLite: TM, глосарії, коміти IR, завдання, версії сегментів, аудит |
| `tdcat-qa` | гейти й звіт |
| `tdcat-core` | конвеєр, спільний для GUI, CLI й MCP |
| `tdcat-mcp` | MCP-сервер |
| `app` | `tdcat.exe` (CLI) і `tdcat-gui.exe` (egui) |

Докладніше: [docs/architecture.md](docs/architecture.md), [docs/cat-formats.md](docs/cat-formats.md).

## Збирання з вихідного коду

Потрібні Rust 1.95+ (MSVC на Windows) і PDFium для PDF-функцій.

```powershell
git clone https://github.com/yevheniikhan/td.cat
cd td.cat
cargo build --release
# PDFium: https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium%2F8179
# покладіть pdfium.dll у target\release або задайте TDCAT_PDFIUM_DIR
cargo test --workspace
```

Тестові файли генерує `python fixtures/make_fixtures.py` (python-docx, python-pptx, reportlab).
CI збирає й тестує на Windows і Linux; тег `v*` публікує ZIP для Windows із `pdfium.dll`.

## Обмеження й дорожня карта

Реалізовано фази концепції 0–3 і основу фаз 5–6. Чого ще немає:

| Тема | Стан |
|---|---|
| Скани й OCR (ocrs/Tesseract, inpainting фону, шаруватий PDF) | скан визначається й позначається; OCR у плані |
| Режим A (reflow через HTML/Typst) | у плані; зараз PDF завжди overlay (режим B) |
| Стилі всередині речення в PDF | у PDF блок набирається домінантним стилем блоку; у DOCX/PPTX теги стилів зберігаються |
| Справжній шейпінг RTL (rustybuzz) і біді | у плані |
| MQXLIFF, SmartArt і діаграми PPTX, тексти в групах XObject PDF | у плані |
| Prepress (PDF/X, ICC), експорт у PNG/JPEG, вбудований редактор блоків | у плані (рендер сторінки в PNG уже є: `tdcat render`) |
| Семантичний QA (LaBSE, GLiNER через ONNX), візуальна LLM, SSIM нетекстових зон | у плані |
| Підпис бінарних файлів, інсталятор MSI | у плані |

Помилки й ідеї: [Issues](https://github.com/yevheniikhan/td.cat/issues).

## Ліцензія

MIT або Apache-2.0 на вибір. PDFium (BSD-3/Apache-2.0) завантажується як окрема DLL; AGPL-компонентів
(MuPDF, PyMuPDF, Ghostscript) немає, тож закритий дистрибутив можливий без комерційних ліцензій.

Автор концепції й проєкту: **Павло Кравець** (Pavlo Kravets).

---

## English summary

**td.cat** translates PDF, DOCX and PPTX while keeping the layout. It is a native Windows application
written in Rust (egui GUI, CLI and an MCP server) with a CAT core.

- **PDF overlay (mode B):** the original PDF is kept; only text objects of translated blocks are
  replaced in the same bounding boxes. Text first grows into white space, then shrinks (never below
  85 %); fonts are matched metrically with Cyrillic coverage; overflow and missing glyphs fail QA.
- **DOCX/PPTX without Office:** run fragmentation is normalised, inline formatting, links, tracked
  insertions, images, fields and footnotes become opaque tags, and untouched parts are copied
  byte for byte.
- **Providers:** DeepL (account glossaries, XML tag handling), Google Gemini, Anthropic Claude,
  Ollama, any OpenAI-compatible server, Claude via MCP, plus offline pseudo-translation.
- **CAT:** sentence segmentation, protected numbers/URLs/citations, quote policies, segment statuses
  mapped to Trados and XLIFF 2.0, SQLite translation memory with fuzzy and context (101 %) matches,
  TMX, glossaries with taxonomy and priority merge, TBX, SDLXLIFF and XLIFF 2.0 round trips,
  incremental updates, versioned IR, append-only hash-chained audit log.
- **QA:** hard gates (tags, locked blocks, quotes, empty, positions, glyphs) and soft checks, with
  JSON and HTML reports.

Download the Windows build from [Releases](https://github.com/yevheniikhan/td.cat/releases), unzip and
run `tdcat-gui.exe`. Build from source with `cargo build --release` and put `pdfium.dll` next to the
executables. Dual-licensed under MIT or Apache-2.0.
