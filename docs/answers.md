# Quick answers

Sums, units, currencies, times, dates and weather, plus timers, reminders, translating and definitions.

[Back to the overview](../README.md)

## Quick answers

Type a question and the answer appears as the first row, above apps. Enter copies the answer (the bar closes); on a weather answer, Enter opens a web search for the forecast instead. Numbers are shown in your Windows number format, and you may type `,` or `.` as the decimal mark.

| You type | You get |
|---|---|
| `12*7`, `15% of 80`, `sqrt(2)`, `2pi` | The result |
| `5.5 km in m`, `70 f in c`, `3 cups in ml`, `1 km³ in l`, `1 kcal in kj`, `1 bar in psi` | The conversion: length, area, volume, mass, temperature, speed, data, time, energy, power and pressure. Case tells a few symbols apart: `Mm` is megameters but `mm` millimeters, `Mb` megabits but `MB` megabytes |
| `20 usd in eur`, `$20 in gbp` | The conversion at the European Central Bank's latest rates |
| `20 usd` | The same, into your home currency |
| `time` | The time with seconds and the weekday here, with today's date. It counts up while the bar is open; Enter copies the time of that moment |
| `time tokyo` | The same for there, and how far ahead or behind you it is |
| `in 45 days`, `3 weeks ago`, `days until 24 dec` | The date, or the number of days |
| `weather london` | The weather there now; Enter opens a web search for it |
| `weather` | The weather in your `weather_city` |

Only text that is clearly a question gets an answer: a bare number or an app name is never read as maths. The answer comes first, and your other matches follow below as usual. A bare `time`, `weather` or `20 usd` could also be an app's name, so its answer is ranked like one instead of always coming first.

A currency or weather answer needs the internet. The row says `Getting rates…` or `Getting weather for London…` for a moment and turns into the answer by itself. If a city is not found, or you are offline, the row says so. Answers are never saved: not in past searches, not as recent launches, not as pins.

**Web search.** Four searches are built in. Type the name, a space, then what to search for; Enter opens it in your browser.

| You type | Searches |
|---|---|
| `? text` (also `?text`) | Your search engine (DuckDuckGo unless you set `search_engine`) |
| `? https://example.com` | Opens the link itself instead of searching for it (a word starting `http://`, `https://` or `www.`) |
| `g text` | Google |
| `yt text` | YouTube |
| `gh text` | GitHub |

**Ask Claude.** `claude text` opens the Claude app in a new chat that starts with your text. Without the app it opens claude.ai in your browser instead. Flick looks for the app when it starts and whenever the config is reloaded, so after installing Claude, pick Reload in the tray menu (or change any setting). A shortcut of your own named `claude` replaces this one.

To add another engine, add a shortcut that opens its search page with `{arg}` where the text goes (see [Shortcuts](shortcuts.md#shortcuts)):

```toml
[[shortcut]]
name = "w"
about = "Search Wikipedia"
open = "https://en.wikipedia.org/w/index.php?search={arg}"
```

A shortcut of yours with the same name (or alias) as a built-in one replaces it. Like all shortcut arguments, what you type after the name is never saved.

The config keys for quick answers, all optional:

- `online`: `false` stops every request; currency and weather rows then say `Online answers are off`. The default is `true`.
- `weather_city`: the city for a bare `weather`, for example `"London"`.
- `currency`: the currency for a bare `20 usd`, for example `"EUR"`. Leave it out to use the currency of your Windows region.
- `temperature_unit`: `"c"` or `"f"`. Leave it out to follow your Windows region.
- `search_engine`: the search page `?` uses (and Enter on a weather answer), starting with `https://` and containing `{arg}`.

## Timers and reminders

- `timer 5m`, `timer 90s`, `timer 1h30m` (a bare number is minutes): the bar shows `Timer 5 min — rings at 14:32`; Enter starts it, counting from that moment.
- `remind 20m pizza`, `remind 18:30 call mum` (today, or tomorrow when that time has passed), `remind tomorrow 9:00 dentist`: Enter sets it. Up to 7 days ahead.
- When one is due, Windows shows a notification from Flick with the note (`Timer done` for a timer).
- `timers` (also `reminders`) lists what is pending with the time left; Enter on one, then Enter again, cancels it.
- `pomodoro` starts four rounds of 25 minutes of work and 5-minute breaks, with a 15-minute break after the last round. Each change is a notification (`Pomodoro: break (5 min)`, `Pomodoro: back to work (round 2 of 4)`). `pomodoro 50/10` sets 50 minutes of work and 10-minute breaks (the long break is three short ones); `pomodoro stop` ends it, leaving your other timers alone. Starting a new one replaces the one running.
- While a timer or a pomodoro runs, the tray icon's tooltip says what comes next and when: `Flick: break in 12 min`, or `Flick: timer in 3 min (+1 more)` when several run.

Flick must be running for a timer or reminder to ring. It starts at login, so a reminder for tomorrow rings as long as you are signed in. One that fell due while Flick was not running shows once at the next start, as `Missed: call mum`.

## Translate and define

`tr guten Morgen` translates between two languages through MyMemory: German and English unless you pick another pair in Settings, Quick answers (or `tr_languages = ["fr", "en"]` in the config, your language first). Text in another language is translated into your language, and text in your language into the second one; with any pair other than German and English that second case takes two requests. For a one-off, `tr >fr good morning` translates into French whatever the pair is. About 28 languages are offered.

`def serendipity` shows up to three meanings per language from English Wiktionary, for English and German words. Enter copies the row. A lookup starts only once you pause typing, and only while `online` is on; with it off the row says `Online answers are off` and Enter opens Settings. Answers are kept in memory only, until Flick quits.
