// TheAudioDB 只读 spike（#785 / 父单 #51）
//
// 目的：在不改生产刮削链路、不写真实 NAS 的前提下，量一量「接 TheAudioDB」相对现有免 key 文本源
// （MusicBrainz / iTunes，产品已接入）能带来多少**新增正确候选**、多少**新增错误候选**。
//
// 只读：只发 HTTP 查询，不连产品数据库、不碰 NAS、不写任何生产状态。
// 免 key：TheAudioDB 用官方免费 test key（`123`），不落任何私有凭据。
//
// 复现：
//   node docs/design/theaudiodb-spike/spike.mjs [outJson]
// 样本：docs/design/theaudiodb-spike/sample.json（口径写在文件里的 note 字段）。
//
// 判定口径（对三个源用同一把尺子，避免跨源比原始分数）：
//   1. 每首按 **artist + title 文本查询**，只取**第 1 条结果**当该源的 top1；
//   2. top1「正确」= 标题相似且艺术家对得上（trad→simp 归一后比较）；
//   3. 「新增正确候选」= TheAudioDB top1 正确，而现有两源都拿不出正确 top1；
//   4. 「新增错误候选」= TheAudioDB 有结果但 top1 不正确，而现有源本来是对的；
//   5. 其余记「无变化」（再细分 bothOK / bothWrong）。

import fs from "node:fs";
import path from "node:path";

const UA = "MusicShelf/0.2 spike (+https://github.com/lunnlew/music-tagger)";
const TADB_KEY = "123"; // TheAudioDB 官方免费 test key（非私有凭据）
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------------------------------------------------------------- 归一化

/** 繁 → 简：用仓库自己的 zh-hant 字典反推字符映射（不需要额外依赖）。 */
function buildTradToSimp() {
  const here = path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
  const candidates = [
    path.join(here, "..", "..", "..", "web", "src", "i18n", "dict.zh-hant.ts"),
    path.join(here, "..", "..", "web", "src", "i18n", "dict.zh-hant.ts"),
    path.join(here, "..", "web", "src", "i18n", "dict.zh-hant.ts"),
  ];
  const map = new Map();
  let text = "";
  for (const p of candidates) {
    try {
      text = fs.readFileSync(p, "utf8");
      break;
    } catch {
      /* 换下一个候选 */
    }
  }
  if (!text) return map;
  const re = /"([^"\\]{1,4})":\s*"([^"\\]{1,4})"/g;
  let m;
  while ((m = re.exec(text))) {
    const [simp, trad] = [m[1], m[2]];
    if (simp.length === trad.length) {
      for (let i = 0; i < trad.length; i++) if (trad[i] !== simp[i]) map.set(trad[i], simp[i]);
    }
  }
  return map;
}
const TRAD2SIMP = buildTradToSimp();

// `dict.zh-hant.ts` 是**界面词表**，反推出来只有 200 多字，`陳/誇/學/飛/紅/國/東` 这类常用字不在里面
// （验证实测：陈北屿《喧哗》、秦岳《挥别》、落日飞行《My Lullaby》会被误判成错）。
// 这里补一张常用字表，与上面反推出来的映射合并使用；两类来源都写在报告「技术附录」里。
const EXTRA_TRAD2SIMP = {
  陳: "陈", 誇: "夸", 學: "学", 飛: "飞", 紅: "红", 國: "国", 東: "东", 張: "张", 傑: "杰", 倫: "伦",
  華: "华", 語: "语", 鄧: "邓", 夢: "梦", 響: "响", 醜: "丑", 兒: "儿", 屍: "尸", 會: "会", 愛: "爱",
  貴: "贵", 聲: "声", 樂: "乐", 團: "团", 較: "较", 親: "亲", 綠: "绿", 葉: "叶", 車: "车", 員: "员",
  紳: "绅", 達: "达", 媽: "妈", 戲: "戏", 舊: "旧", 燈: "灯", 點: "点", 邊: "边", 過: "过", 這: "这",
  誰: "谁", 麼: "么", 髮: "发", 鬱: "郁", 麵: "面", 場: "场", 順: "顺", 風: "风", 雲: "云", 陽: "阳",
  陰: "阴", 陸: "陆", 隊: "队", 頁: "页", 題: "题", 顏: "颜", 機: "机", 鳥: "鸟", 魚: "鱼",
  馬: "马", 麗: "丽", 灣: "湾", 臺: "台", 爾: "尔", 靜: "静", 聽: "听", 說: "说", 讀: "读",
};
for (const [trad, simp] of Object.entries(EXTRA_TRAD2SIMP)) if (!TRAD2SIMP.has(trad)) TRAD2SIMP.set(trad, simp);

const toSimp = (s) => {
  let out = "";
  for (const ch of String(s || "")) out += TRAD2SIMP.get(ch) || ch;
  return out;
};

/** 比大字、比小写、去掉标点与空白；保留 CJK。 */
const norm = (s) =>
  toSimp(String(s || ""))
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]/gu, "");

/** 二元组 Dice 相似度；一方是另一方的子串时按长度比给分。 */
function similarity(a, b) {
  if (!a || !b) return 0;
  if (a === b) return 1;
  const [s, l] = a.length <= b.length ? [a, b] : [b, a];
  if (l.includes(s)) return s.length / l.length;
  const grams = (x) => {
    const m = new Map();
    for (let i = 0; i < x.length - 1; i++) m.set(x.slice(i, i + 2), (m.get(x.slice(i, i + 2)) || 0) + 1);
    return m;
  };
  const ga = grams(a);
  const gb = grams(b);
  let inter = 0;
  let total = 0;
  for (const [g, n] of ga) {
    total += n;
    inter += Math.min(n, gb.get(g) || 0);
  }
  for (const [, n] of gb) total += n;
  return total ? (2 * inter) / total : 0;
}

const TITLE_MIN = 0.6;
const ARTIST_MIN = 0.5;

function titleOk(truth, cand) {
  const t = norm(truth);
  const c = norm(cand);
  if (!t || !c) return false;
  return similarity(t, c) >= TITLE_MIN;
}

/** 艺术家对得上：整体相似，或拆开的任一段（"A feat. B" / "A & B" / 中英并写）能对上。 */
function artistOk(truth, cand) {
  const t = norm(truth);
  const c = norm(cand);
  if (!t || !c) return false;
  if (similarity(t, c) >= ARTIST_MIN) return true;
  const parts = String(truth).split(/[,&/、·]|feat\.?|ft\.?|with /i).map(norm).filter((x) => x.length >= 2);
  return parts.some((p) => c.includes(p) || p.includes(c));
}

// ---------------------------------------------------------------- HTTP

async function getJson(url, { tries = 3, gaps = [1100, 2500] } = {}) {
  let lastErr = null;
  for (let i = 0; i < tries; i++) {
    const t0 = Date.now();
    try {
      const r = await fetch(url, { headers: { "User-Agent": UA, Accept: "application/json" } });
      const ms = Date.now() - t0;
      const text = await r.text();
      if (!r.ok) {
        lastErr = Object.assign(new Error(`HTTP ${r.status}`), { ms, status: r.status, body: text.slice(0, 120) });
        // 4xx 不重试（限流 429 除外）
        if (r.status !== 429 && r.status < 500) return { err: lastErr, ms, status: r.status };
        await sleep(gaps[Math.min(i, gaps.length - 1)]);
        continue;
      }
      let json = null;
      try {
        json = JSON.parse(text);
      } catch {
        lastErr = new Error("非 JSON 响应");
        await sleep(gaps[Math.min(i, gaps.length - 1)]);
        continue;
      }
      return { json, ms, status: r.status, bytes: text.length };
    } catch (e) {
      lastErr = Object.assign(e, { ms: Date.now() - t0 });
      await sleep(gaps[Math.min(i, gaps.length - 1)]);
    }
  }
  return { err: lastErr, ms: lastErr?.ms ?? 0, status: lastErr?.status ?? 0 };
}

// ---------------------------------------------------------------- 三个源

async function tadbTrack(artist, title) {
  const u = `https://www.theaudiodb.com/api/v1/json/${TADB_KEY}/searchtrack.php?s=${encodeURIComponent(artist)}&t=${encodeURIComponent(title)}`;
  const r = await getJson(u);
  const list = r.json?.track || null;
  const hit = Array.isArray(list) ? list.find((x) => x && (x.strTrack || x.strArtist)) || null : null;
  return {
    source: "theaudiodb",
    ms: r.ms,
    status: r.status,
    err: r.err ? String(r.err.message || r.err) : null,
    any: Boolean(hit),
    cand: hit && {
      title: hit.strTrack,
      artist: hit.strArtist,
      album: hit.strAlbum || null,
      year: hit.intYearReleased ? String(hit.intYearReleased) : null,
      cover: Boolean(hit.strTrackThumb || hit.strAlbumThumb),
      duration: hit.intDuration ? Number(hit.intDuration) / 1000 : null,
    },
  };
}

async function mbTrack(artist, title) {
  const q = `recording:"${title.replace(/"/g, "")}" AND artist:"${artist.replace(/"/g, "")}"`;
  const u = `https://musicbrainz.org/ws/2/recording?query=${encodeURIComponent(q)}&fmt=json&limit=5`;
  const r = await getJson(u);
  const rec = Array.isArray(r.json?.recordings) ? r.json.recordings[0] : null;
  const credit = rec?.["artist-credit"]?.[0]?.name || null;
  const rel = Array.isArray(rec?.releases) ? rec.releases[0] : null;
  return {
    source: "musicbrainz",
    ms: r.ms,
    status: r.status,
    err: r.err ? String(r.err.message || r.err) : null,
    any: Boolean(rec),
    cand: rec && {
      title: rec.title,
      artist: credit,
      album: rel?.title || null,
      year: rel?.date ? String(rel.date).slice(0, 4) : null,
      cover: null, // 封面要走 CAA 另查，本 spike 不计
      duration: rec.length ? Number(rec.length) / 1000 : null,
    },
  };
}

async function itunesTrack(artist, title) {
  // 口径与产品侧 `crates/mt-sources/src/itunes.rs` 一致：**不加 `country=CN`**
  // （加了华语专辑常返回 0 条），UA 也用产品那条。
  // 产品侧 iTunes 走的是 `entity=album`（专辑检索）；本 spike 为了和另外两个源做**曲目级**同口径比较，
  // 这里查 `entity=song`。这条差异在报告里如实写明。
  const u = `https://itunes.apple.com/search?term=${encodeURIComponent(`${artist} ${title}`)}&entity=song&limit=5`;
  const r = await getJson(u);
  const hit = Array.isArray(r.json?.results)
    ? r.json.results.find((x) => x.kind === "song" || x.wrapperType === "track") || r.json.results[0] || null
    : null;
  return {
    source: "itunes",
    ms: r.ms,
    status: r.status,
    err: r.err ? String(r.err.message || r.err) : null,
    any: Boolean(hit),
    cand: hit && {
      title: hit.trackName,
      artist: hit.artistName,
      album: hit.collectionName || null,
      year: hit.releaseDate ? String(hit.releaseDate).slice(0, 4) : null,
      cover: Boolean(hit.artworkUrl100),
      duration: hit.trackTimeMillis ? Number(hit.trackTimeMillis) / 1000 : null,
    },
  };
}

// ---------------------------------------------------------------- 主流程

const SAMPLE_PATH = process.argv[3] || new URL("./sample.json", import.meta.url);
const SAMPLE = JSON.parse(fs.readFileSync(SAMPLE_PATH, "utf8"));
const OUT = process.argv[2] || "theaudiodb-spike.out.json";

const rows = [];
for (const [i, t] of SAMPLE.tracks.entries()) {
  const tag = `[${i + 1}/${SAMPLE.tracks.length}] ${t.artist} - ${t.title}`;
  const tadb = await tadbTrack(t.artist, t.title);
  await sleep(2100); // 官方免费档 30 次/分钟
  const mb = await mbTrack(t.artist, t.title);
  await sleep(1100); // MB 1 次/秒
  const itunes = await itunesTrack(t.artist, t.title);
  await sleep(1500); // iTunes 约 20 次/分钟

  const judge = (x) =>
    x.any && x.cand
      ? { correct: titleOk(t.title, x.cand.title) && artistOk(t.artist, x.cand.artist) }
      : { correct: false };

  const jT = judge(tadb);
  const jM = judge(mb);
  const jI = judge(itunes);
  const baseOk = jM.correct || jI.correct;

  let cls;
  if (jT.correct && !baseOk) cls = "new-correct";
  else if (!jT.correct && tadb.any && baseOk) cls = "new-wrong";
  else if (jT.correct && baseOk) cls = "unchanged-both-ok";
  else if (!jT.correct && !baseOk) cls = "unchanged-both-miss";
  else cls = "unchanged";

  rows.push({
    ...t,
    class: cls,
    tadb: { ...tadb, correct: jT.correct },
    mb: { ...mb, correct: jM.correct },
    itunes: { ...itunes, correct: jI.correct },
  });
  console.log(`${tag} → tadb:${jT.correct ? "ok" : tadb.any ? "wrong" : "miss"} mb:${jM.correct ? "ok" : mb.any ? "wrong" : "miss"} itunes:${jI.correct ? "ok" : itunes.any ? "wrong" : "miss"} ${cls}`);
}

// ---------------------------------------------------------------- 汇总

const count = (fn) => rows.filter(fn).length;
const cell = (r) => `${r.lang}/${r.pop}`;

const summary = {
  measuredAt: new Date().toISOString(),
  samples: rows.length,
  strata: Object.fromEntries(
    [...new Set(rows.map(cell))].sort().map((k) => [k, count((r) => cell(r) === k)]),
  ),
  albumStructure: {
    withAlbum: count((r) => r.album),
    noAlbum: count((r) => !r.album),
  },
  verdicts: {
    newCorrect: count((r) => r.class === "new-correct"),
    newWrong: count((r) => r.class === "new-wrong"),
    unchangedBothOk: count((r) => r.class === "unchanged-both-ok"),
    unchangedBothMiss: count((r) => r.class === "unchanged-both-miss"),
  },
  top1Correct: {
    theaudiodb: count((r) => r.tadb.correct),
    musicbrainz: count((r) => r.mb.correct),
    itunes: count((r) => r.itunes.correct),
  },
  anyHit: {
    theaudiodb: count((r) => r.tadb.any),
    musicbrainz: count((r) => r.mb.any),
    itunes: count((r) => r.itunes.any),
  },
  fieldCompletenessOnMatched: {
    theaudiodb: fieldStats("tadb"),
    itunes: fieldStats("itunes"),
    musicbrainz: fieldStats("mb"),
  },
  latencyMs: {
    theaudiodb: percentile(rows.map((r) => r.tadb.ms)),
    musicbrainz: percentile(rows.map((r) => r.mb.ms)),
    itunes: percentile(rows.map((r) => r.itunes.ms)),
  },
  errors: {
    theaudiodb: rows.filter((r) => r.tadb.err).map((r) => `${r.artist} - ${r.title}: ${r.tadb.err}`),
    musicbrainz: rows.filter((r) => r.mb.err).map((r) => `${r.artist} - ${r.title}: ${r.mb.err}`),
    itunes: rows.filter((r) => r.itunes.err).map((r) => `${r.artist} - ${r.title}: ${r.itunes.err}`),
  },
  byStratum: Object.fromEntries(
    [...new Set(rows.map(cell))].sort().map((k) => {
      const rs = rows.filter((r) => cell(r) === k);
      return [
        k,
        {
          n: rs.length,
          newCorrect: rs.filter((r) => r.class === "new-correct").length,
          newWrong: rs.filter((r) => r.class === "new-wrong").length,
          tadbOk: rs.filter((r) => r.tadb.correct).length,
          baselineOk: rs.filter((r) => r.mb.correct || r.itunes.correct).length,
        },
      ];
    }),
  ),
  rows,
};

/** top1 正确的那几首里，各字段（专辑 / 年份 / 封面 / 时长）填得上的条数。 */
function fieldStats(source) {
  const matched = rows.filter((r) => r[source].correct && r[source].cand).map((r) => r[source].cand);
  // 布尔字段（封面）只在 `true` 时算「有」：`false` 与 null 一样是缺。
  const has = (k) =>
    matched.filter((c) => {
      const v = c[k];
      return v !== null && v !== undefined && v !== "" && v !== false;
    }).length;
  return {
    matched: matched.length,
    album: has("album"),
    year: has("year"),
    cover: has("cover"),
    duration: has("duration"),
  };
}

function percentile(values) {
  const v = values.filter((x) => Number.isFinite(x)).sort((a, b) => a - b);
  if (!v.length) return null;
  const at = (p) => v[Math.min(v.length - 1, Math.max(0, Math.round((p / 100) * (v.length - 1))))];
  return { p50: at(50), p95: at(95), max: v[v.length - 1] };
}

fs.writeFileSync(OUT, JSON.stringify(summary, null, 2));
console.log(`\n写入 ${OUT}`);
console.log(JSON.stringify({ verdicts: summary.verdicts, top1Correct: summary.top1Correct, anyHit: summary.anyHit, strata: summary.strata }, null, 2));
