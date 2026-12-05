# OpenDeck Weather

An [OpenDeck](https://github.com/nekename/OpenDeck) plugin modelled on Elgato's
[Weather](https://marketplace.elgato.com/product/weather-info-5c3b5556-febc-4a3d-939d-469c15057407)
plugin for Stream Deck. It has three actions - **Weather**, **Forecast** and **Air
Quality** - each assignable to a key or a dial. Data comes from
[Open-Meteo](https://open-meteo.com): free, and no API key or account needed.

For a location in Portugal, every card also carries IPMA's official weather warnings
(see [Weather warnings](#weather-warnings-portugal)).

Runs in OpenDeck on Linux (x86_64 and aarch64) and on macOS with Apple Silicon. The code
has no platform-specific parts; Windows has never been tried, so the manifest doesn't
offer it there.

## Actions

### Weather

Current conditions at your location: an icon (day and night variants), the temperature,
and the sky condition, plus when rain next starts or stops in the coming 12 hours, from
the hourly forecast: `Rain at 16:00` when it is dry now, `Rain until 18:00` when it is
raining, `Dry next 12h` when every hour is forecast dry. An hour counts as wet when its
forecast is rain, drizzle, snow, showers or thunderstorms, or its chance of rain is at
least 50%. When the forecast doesn't reach far enough to tell (no chance given for an
hour, or rain all 12 hours), the card shows the location name and condition as before.

- **Key** - the rain line replaces the condition only when rain starts or stops within
  12 hours, so a dry day still shows the sky. Press for today's high/low and the "feels
  like" temperature; press again for the UV index (colored by its WHO band: low,
  moderate, high, very high, extreme) with the wind direction, speed and gusts
  (`NW 18 · gusts 35`); a third press goes back.
- **Dial** - the rain line replaces the location name under the condition. Rotate to
  scroll the hourly forecast up to 24 hours ahead (time, temperature, chance of rain);
  press and turn to scroll the days instead, up to 6 days ahead (the same card a
  Forecast dial shows for that day). Press the dial or tap the strip for the details
  screen: high/low, feels-like, wind and humidity. Press or tap again for the second
  page: the UV index, wind direction, speed and gusts, sea-level pressure (hPa, or inHg
  with Imperial units) and the next sunrise or sunset (`Sunset 2h10` within 12 hours,
  `Sunset 19:28` beyond). A third press shows the next 12 hours as a chart: the current
  icon and temperature on the left, and one bar per hour from the current one (marked
  `Now`), its height the chance of rain and its colour the temperature (blue cold to
  red hot); an hour the forecast gives no chance for is a dashed outline, never an
  empty bar. A fourth press goes back. A value the forecast doesn't give shows `--`. Releasing the dial after a press and turn doesn't open the details.

### Forecast

One day of the 7-day forecast: high/low, condition, and chance of rain.

- **Key** - shows the configured day (tomorrow by default): its icon, high/low, and
  the day with its chance of rain (e.g. `Tomorrow · 70%`; just the day when rain is
  unlikely). Press to step through the following days; after the last day the
  forecast still covers, it wraps back to Today. Put several Forecast keys in a row,
  set to Today, Tomorrow, In 2 days... for a multi-day strip.
- **Dial** - rotate to scroll through the days. Press or tap for sunrise and sunset.

### Air Quality

The current air quality index, colored by category, on the **US AQI** or **European
AQI** scale (your choice).

- **Key** - press to page through PM2.5, PM10, ozone and NO₂ (µg/m³), then pollen: the
  highest of alder, birch, grass, mugwort, olive and ragweed, with its name (grains/m³).
  Pollen data covers Europe only, in season; elsewhere the page shows `--` and "No
  pollen data".
- **Dial** - rotate to page through them. Press or tap to jump back to the index.

### Weather warnings (Portugal)

For a location in Portugal (mainland, Madeira and the Azores), every card of every
action shows a small warning triangle in its top-left corner while
[IPMA](https://www.ipma.pt) has a yellow, orange or red warning active for that
location's district or island group, in the colour of the highest one. The area is
picked automatically: the district of the nearest place in IPMA's own list, so a town
near a district border can get its neighbour's warnings (Covilhã gets Guarda's, for
example), and Madeira maps to its south coast or Porto Santo areas (IPMA's north-coast
and mountain areas have no place in that list). Every type counts: rain, wind, fog,
snow, heat, cold, thunderstorms and rough seas. On the Weather details screen (first
press), the warning replaces "feels like" while it lasts: `Rain until 18:00`, or
`Wind until Thu 06:00` when it ends on another day. Elsewhere, or once a request to
IPMA has failed (an older feed could show a warning IPMA has since lifted), the cards
look exactly as without it.

Any scrolled, paged or details screen returns to its resting screen 15 seconds after
your last press or turn.

On a dial, **hold the touch strip** to fetch fresh data now instead of waiting for the
10-minute refresh. After a failed request it still waits the usual minute before trying
again, so holding it during an outage doesn't flood Open-Meteo.

## Settings

Every action has the same settings:

- **Location** - type a city or postal code, press Search (or Enter), and pick the right
  match from the list. The search runs through Open-Meteo's geocoding API.
  **Use for all actions** makes it the default location: every action without a
  location of its own uses it, so a row of Forecast keys needs only one search. An
  action with its own location can go back to the default with **Use the default
  instead**.
- **Units** - Metric (°C, km/h) or Imperial (°F, mph).
- **Day** (Forecast only) - which day the key shows when you're not browsing.
- **Index** (Air Quality only) - US or European AQI.

Until a location (its own or the default) is set, an action shows a map pin and
"Set location".

## How it fetches data

- All keys and dials for the same place and units share one cached request. Forecasts
  and air quality are re-fetched at most every 10 minutes. Each action re-renders every
  minute, so the current hour stays up to date.
- If a request fails, the last good data stays on screen for up to 3 hours, and the
  plugin tries again at the next minute's refresh. Data older than 10 minutes is
  marked: its number turns gray and a small clock appears on the icon. A Weather key
  then shows the forecast for the current hour rather than the old reading. With no
  data at all, the key shows a crossed-out cloud and "No data".
- Fetches never hold up the deck: a press or turn always responds at once, even while
  the network is slow or down.
- Times (hours, sunrise, sunset) use the location's local time, not your machine's.
- IPMA's warnings are one document for the whole country, fetched at most every 10
  minutes and only while some action shows a place in Portugal. The request carries no
  coordinates; the area is worked out on your machine. It never holds up a card: a
  card drawn before the warnings arrive gets its badge at the next minute's refresh.

## Installing

Download the latest `.streamDeckPlugin` and `SHA256SUMS` from
[Releases](https://github.com/jfms7s/opendeck-weather/releases), and verify that the
bundle was built by this repository's release workflow:

```bash
gh attestation verify opendeck-weather.streamDeckPlugin --repo jfms7s/opendeck-weather \
  --signer-workflow jfms7s/opendeck-weather/.github/workflows/release.yml
```

Optionally, check the download wasn't corrupted with `sha256sum -c SHA256SUMS` (on
macOS, `shasum -a 256 -c SHA256SUMS`). `SHA256SUMS` comes from the same release page,
so it only catches a damaged download; the attestation is the check that matters.

Then either double-click it (if your file manager associates the extension with
OpenDeck) or unzip it into OpenDeck's plugin folder and restart OpenDeck (OpenDeck
only loads plugins at startup):

- Linux: `~/.config/opendeck/plugins/`
- macOS: `~/Library/Application Support/opendeck/plugins/`

On macOS, a bundle unzipped by hand (e.g. in Finder) is marked as downloaded and
Gatekeeper refuses to start the binary. **Only if the attestation check above passed**,
clear the mark on the plugin's binary:

```bash
xattr -d com.apple.quarantine ~/Library/Application\ Support/opendeck/plugins/com.jfms7s.weather.sdPlugin/opendeck-weather-aarch64-apple-darwin
```

## Manual smoke-test checklist

Run this in a live OpenDeck + Stream Deck session on Linux before publishing a release,
and the Mac list on a Mac when the release needs a Mac run (Releasing, step 4). Record
the result per item: pass, fail or **not run** (with why). Each release's draft notes start with this list, unticked, under an `UNVERIFIED`
line: tick or annotate each item there, fill in the run details and delete the
`UNVERIFIED` line before publishing. The full run (date, OpenDeck version, platform,
Stream Deck model, per-item notes) goes in that release's smoke log,
`releases/vX.Y.Z-smoke.md` in the maintainer's project notes (kept outside this
repository), which the release notes link.

<!-- smoke-checklist:start (scripts/release-body.mjs copies everything up to the end marker into each draft release) -->

- [ ] A new Weather key shows a map pin and "Set location".
- [ ] In the property inspector, searching "Lisbon" lists several matches, including
      "Lisbon, Lisbon District, Portugal" and "Lisbon, Ohio, United States". Picking one
      updates the key within a few seconds.
- [ ] Searching nonsense (`zzzqqq`) shows "No matches".
- [ ] Switching Units to Imperial changes the key to °F.
- [ ] At rest, a Weather dial shows `Rain at HH:MM`, `Rain until HH:MM` or `Dry next 12h`
      under the condition, matching the hourly forecast's chance of rain when rotated;
      a Weather key shows the same `Rain at` / `Rain until` line instead of the
      condition only when rain starts or stops within 12 hours.
- [ ] Pressing the Weather key shows high/low and "Feels ..."; pressing again shows
      `UV n` (colored) over `NW 18 · gusts 35`-style wind; a third press returns to the
      current temperature. About 15s after the last press it goes back on its own.
- [ ] On a dial, rotating Weather clockwise steps through the hours (the label shows the
      hour, e.g. `16:00`). It stops at +24h, and rotating back stops at "now". Pressing
      shows the details screen; pressing again shows the second page with pressure and
      `Sunset ...` / `Sunrise ...` on its last line; pressing again switches the strip to
      the 12-hour chart (icon and temperature left, 12 coloured bars right, `Now` under
      the first, legible, nothing left over from the card layout), and a fourth press
      brings the normal card back. A Weather key's presses never show the chart.
- [ ] On a dial, pressing and turning Weather steps through the days (tomorrow's
      high/low, as on a Forecast dial), stops at 6 days ahead, and back at "now";
      releasing the dial afterwards does not open the details screen.
- [ ] Holding the touch strip on a dial keeps its screen and the dial stays responsive.
      With the network off, holding it again and again over a minute logs at most one
      or two "refresh failed" warnings, not one per hold.
- [ ] A Forecast key set to "Tomorrow" shows "Tomorrow" with its chance of rain (e.g.
      `Tomorrow · 70%`) under the high/low. Pressing it steps to the next dates and
      wraps back to Today after the last day.
- [ ] "Use for all actions" on one action's location makes a new, unconfigured action
      show that place; "Use the default instead" on another switches it to the default.
- [ ] On a dial, pressing Forecast shows `↑HH:MM ↓HH:MM` sunrise/sunset.
- [ ] Air Quality shows a number colored by category. Presses page through PM2.5 → PM10
      → Ozone → NO₂ → Pollen → index. For a European location in season the pollen page
      names a series (e.g. "Grass pollen"); elsewhere it shows `--` and "No pollen data".
      Switching Index to European changes the number and category.
- [ ] For a place in Portugal while IPMA (<https://www.ipma.pt/pt/otempo/prev-sam/>) has
      a warning active for its district, every card shows a triangle in the warning's
      colour, top-left, within about a minute, and the Weather details screen reads
      `<Type> until HH:MM`; a place outside Portugal (and Portugal with no warning)
      shows no triangle. (Not every run will have a live warning: say so if none.)
- [ ] With the network down (e.g. `nmcli networking off`), keys keep showing their last
      data. A key given a new, never-fetched location shows "No data". After the network
      comes back, the keys recover within about a minute.
- [ ] With requests to Open-Meteo hanging instead of failing
      (`sudo iptables -A OUTPUT -p tcp --dport 443 -d api.open-meteo.com,air-quality-api.open-meteo.com,geocoding-api.open-meteo.com -j DROP`;
      only those hosts are blocked, and their names resolve once, when the rule is
      added, so a DNS change mid-test can let a request through), after about 10 minutes
      the values turn gray with a clock badge. With the rule still in place, press keys
      and turn dials repeatedly over about a minute: every refresh now hangs, and
      presses and turns respond at once even then. Remove the rule
      (`sudo iptables -D OUTPUT -p tcp --dport 443 -d api.open-meteo.com,air-quality-api.open-meteo.com,geocoding-api.open-meteo.com -j DROP`):
      the keys recover within about a minute.

On a Mac (Apple Silicon), additionally - with the draft release's bundle, when the
release needs a Mac run (Releasing, step 4):

- [ ] The release bundle installs through OpenDeck and every action above renders.
- [ ] `xattr -l` on the installed `opendeck-weather-aarch64-apple-darwin` shows no
      `com.apple.quarantine`.
- [ ] Weather, Forecast and Air Quality refresh on keys and a dial; location search works.
- [ ] With Wi-Fi off, keys keep their last data and recover after it comes back.

The hanging-request case is Linux-only on purpose: the code has no platform-specific
paths, and the Linux step covers it.

<!-- smoke-checklist:end -->

## Development

```bash
cargo fmt --check                            # what CI runs
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked                          # unit tests (no internet needed)
cargo build --release --locked
node build.mjs                               # assembles dist/<uuid>.sdPlugin for this machine
node --test tests/*.test.mjs                 # the inspector script and the draft notes, no deps
cp -r dist/com.jfms7s.weather.sdPlugin ~/.config/opendeck/plugins/
# (macOS: ~/Library/Application\ Support/opendeck/plugins/)
# restart OpenDeck, then work through the smoke-test checklist above
```

`node build.mjs <triple>...` packages binaries built with `--target <triple>`, and
`node build.mjs --all` every target in the manifest (what a release ships).

The API response fixtures in `tests/fixtures/` are real Open-Meteo and IPMA responses (see
`tests/fixtures/README.md`). The parser tests run against them.

The action-list icons (`assets/icons/`) are drawn by the same code as the keys: their
SVG sources in `assets/icon-src/` come from `src/glyphs.rs`. After changing a glyph,
run `cargo test -- --ignored write_icon_sources` and `scripts/render-icons.sh`.

## Mutation testing

[cargo-mutants](https://mutants.rs/) 27.1.0 checks that the tests fail when the code
changes. The settings are in `.cargo/mutants.toml`.

```bash
cargo install --locked cargo-mutants@27.1.0
mkdir -p ~/.cache/mutation-tmp
TMPDIR=~/.cache/mutation-tmp CARGO_BUILD_JOBS=2 cargo mutants -j 2
```

- **Scope:** all of `src/` except `src/main.rs` (module wiring no test reaches) and,
  for now, `query_too_long`: its mutants that let an overlong query through would make
  `an_overlong_search_is_refused_without_a_request` send it to the real geocoding API, and
  tests never reach the network. A pure test still pins that function. The exclusion goes
  once `Services` has a search seam for that test.
- **Baseline:** 81.3% on 2026-12-05 (859 mutants: 532 caught, 2 timed out, 123 missed,
  202 unviable and left out; about 14 minutes locally with `-j 2`). Score = (caught +
  timeout) / (caught + timeout + missed).
- **Threshold:** 76 (baseline floor minus 5), the `threshold` input in
  `.github/workflows/mutation.yml`: the full run fails below it. Raise it as the score
  improves; don't lower it to get a red run through.
- **Report:** `mutants.out/` (`missed.txt` lists the survivors, `outcomes.json` the counts,
  `log/` one log per mutant).
- **CI:** `.github/workflows/mutation.yml` calls `opendeck-plugin-ci`'s reusable
  `mutation.yml`. Every Monday at 02:37 UTC (and on demand with
  `gh workflow run mutation.yml`) it runs every mutant and checks the threshold. On pull
  requests touching `src/`, `Cargo.toml`, `Cargo.lock` or `.cargo/mutants.toml` it
  mutates only the changed lines and only reports; it never blocks a merge and is not a
  required check. Both upload `mutants.out/` as the `mutation-report` artifact (14 days).
- **Equivalent mutants:** when a surviving mutant can't change behaviour, add an
  `exclude_re` entry matching its name (as `cargo mutants --list` prints it) to
  `.cargo/mutants.toml`, with a comment giving the reason. `exclude_re` is also used,
  temporarily and with a reason, for mutants whose tests would reach the network, until
  the test gets a seam. Don't skip a mutant just because no test catches it; add the
  test.

## Releasing

1. Bump `version` in `Cargo.toml` and `Version` in `assets/manifest.json` together
   (`node build.mjs` and CI fail if they differ).
2. Open a `chore: release X.Y.Z` PR with that bump and merge it. The smoke test runs
   on the draft's bundle (step 4), not in the PR.
3. Tag the merge commit `vX.Y.Z` and push the tag. The release workflow tests and builds
   it and creates a **draft** release with the bundle, `SHA256SUMS` and a
   build-provenance attestation. The draft's notes start with the smoke-test checklist
   above, unticked, under an `UNVERIFIED` line (`scripts/release-body.mjs`), followed by
   the generated change list.
4. Install the draft's bundle through OpenDeck on Linux, run the checklist,
   write the release's smoke log, tick or annotate every item in the draft's notes, link
   the log and delete the `UNVERIFIED` line. The release notes are the record; a draft
   whose notes still say `UNVERIFIED` is not published. **When a Mac run is needed:**
   always, until one published release has passed the "On a Mac" items on a real Mac;
   after that, only when the release touches platform-relevant parts since the last
   release that had a Mac run: dependencies (above all TLS: `reqwest`, `rustls*`,
   `security-framework`), `assets/manifest.json`, `build.mjs` or the bundle layout, or
   filesystem paths. Otherwise run the Linux checklist only, mark the "On a Mac" items
   not run and write "Mac: not re-tested (no platform-relevant change since vX.Y.Z)" on
   the notes' macOS run-on line.
5. Publish with `scripts/publish-release.sh vX.Y.Z`, which refuses while the notes say
   `UNVERIFIED` or while GitHub's immutable releases setting is off. Ansible installs the
   latest *published* release, so publishing is what deploys it. Published releases are
   immutable: the assets and the tag are frozen, so a broken release is fixed with a new
   version, never by replacing an asset
   (`gh api repos/jfms7s/opendeck-weather/immutable-releases` must report
   `"enabled":true`; a release published while it is off stays mutable).

## Attribution

Weather data by [Open-Meteo.com](https://open-meteo.com/), licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

Weather warnings by [IPMA](https://www.ipma.pt/) (Instituto Português do Mar e da
Atmosfera), from its [open data](https://api.ipma.pt/).

## License

MIT — see [LICENSE](LICENSE).
