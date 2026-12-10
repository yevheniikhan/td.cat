# CAT-формати

| Формат | Експорт | Імпорт | Для чого |
|---|---|---|---|
| XLIFF 2.0 | так | так | memoQ, Phrase, OmegaT, Smartcat, Okapi |
| SDLXLIFF | так | так | Trados Studio (експериментально, перевіряйте на своїй версії) |
| TMX 1.4b | так | так | обмін TM з Trados (`.sdltm` через TMX), memoQ, OmegaT |
| TBX | так | ні | MultiTerm, термінологічні бази memoQ |
| Двомовний DOCX | так | ні | рецензування поза CAT |
| IR XML / JSON | так | JSON через проєкт `*.tdcat.json` | налагодження, архів, diff |
| MQXLIFF | ні | ні | у плані |

## Статуси

| td.cat | SDLXLIFF `conf` | XLIFF 2.0 `state` | Переходи |
|---|---|---|---|
| not_translated | Draft | initial | → translated |
| translated | Translated | translated | → reviewed, rejected |
| reviewed | ApprovedTranslation | reviewed | → approved, rejected, translated |
| approved | ApprovedSignOff | final | → translated (лише явною правкою, подія в аудиті) |
| rejected | RejectedTranslation | translated | → translated |

## Теги

| td.cat | XLIFF 2.0 | SDLXLIFF | TMX |
|---|---|---|---|
| `<g id="N">…</g>` | `<pc id="N">…</pc>` | `<g id="tB_N">` + `tag-defs/bpt,ept` | `<bpt i="N">`, `<ept i="N">` |
| `<x id="N"/>` | `<ph id="N"/>` | `<x id="tB_N"/>` + `tag-defs/ph` | `<ph x="N">` |

У SDLXLIFF ID тегів мусять бути унікальними в межах файлу, тому td.cat додає префікс блоку (`t{B}_{N}`)
і знімає його при імпорті. При імпорті приймаються також `sc/ec`, `bpt/ept`, `it`, `mrk`.

## Атрибути `sdl:seg`

td.cat пише `conf`, `origin` (`tm`, `mt`, `interactive`, `document-match`), `origin-system`
(провайдер), `percent` (0–100), `text-match="SourceAndTarget"` для контекстного збігу 101 % і
`locked="true"` для 100 % і заблокованих сегментів. Публічної схеми RWS для цих атрибутів немає: вони
описані за реальними файлами й сторонніми парсерами, тож перед виробничим використанням відкрийте
згенерований файл у своїй версії Trados.

## Порядок роботи з Trados

1. `tdcat export doc.docx -f sdlxliff` (td.cat уже підставив переклади з TM, попередньої версії й
   глосарію).
2. Відкрити `doc.uk.sdlxliff` у Trados Studio, перекласти, підтвердити.
3. `tdcat import doc.docx doc.uk.sdlxliff` → `doc.uk.docx` і звіт QA.

Те саме з memoQ через `-f xliff2`.
