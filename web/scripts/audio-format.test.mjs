import test from "node:test";
import assert from "node:assert/strict";

/**
 * #498 验收 6：单曲页「格式」只有一个答案。
 *
 * 现场：同一首歌，右栏抽屉写 MP3，编辑栏「格式」写「未设置」——同一事实两处
 * 两个答案。改成同一个推导入口（`src/lib/audioFormat.ts`）：从 `rel_path`
 * 的扩展名取容器格式，两边都调它。
 */

const mod = await import("../src/lib/audioFormat.ts");

test("formatFromPath 存在", () => {
  assert.equal(typeof mod.formatFromPath, "function", "格式必须由 formatFromPath 统一推导");
});

test("常见容器格式按界面约定显示", () => {
  assert.equal(mod.formatFromPath("Artist/2020 - Album/01 Song.mp3"), "MP3");
  assert.equal(mod.formatFromPath("01 Song.flac"), "FLAC");
  assert.equal(mod.formatFromPath("01 Song.m4a"), "M4A");
  assert.equal(mod.formatFromPath("01 Song.ogg"), "OGG");
  assert.equal(mod.formatFromPath("01 Song.WAV"), "WAV");
  assert.equal(mod.formatFromPath("01 Song.wv"), "WavPack");
});

test("新增格式与别名有明确显示名（不是裸大写扩展名）", () => {
  // 2026-12-10 格式能力表扩展：这些扩展名进了扫描白名单，界面不该显示成「TTA/MP4」之外的猜测
  assert.equal(mod.formatFromPath("01 Song.mp4"), "MP4");
  assert.equal(mod.formatFromPath("01 Song.m4b"), "M4B");
  assert.equal(mod.formatFromPath("01 Song.mp2"), "MP2");
  assert.equal(mod.formatFromPath("01 Song.oga"), "OGG");
  assert.equal(mod.formatFromPath("01 Song.spx"), "Speex");
  assert.equal(mod.formatFromPath("01 Song.wave"), "WAV");
  assert.equal(mod.formatFromPath("01 Song.tta"), "TTA");
  assert.equal(mod.formatFromPath("01 Song.dsf"), "DSF");
});

test("扩展名大小写不敏感", () => {
  assert.equal(mod.formatFromPath("01 SONG.Mp3"), "MP3");
  assert.equal(mod.formatFromPath("a\\b\\c.FlAc"), "FLAC");
});

test("未登记的扩展名不猜，也没有扩展名时返回空串交给调用方占位", () => {
  assert.equal(mod.formatFromPath("01 Song.xyz"), "XYZ");
  assert.equal(mod.formatFromPath("01 Song"), "");
  assert.equal(mod.formatFromPath(""), "");
  assert.equal(mod.formatFromPath(null), "");
  assert.equal(mod.formatFromPath(undefined), "");
});

test("点不在最后一段的文件名里时不算扩展名", () => {
  assert.equal(mod.formatFromPath("Album.2020/01 Song"), "");
  assert.equal(mod.formatFromPath("01 Song."), "");
  assert.equal(mod.formatFromPath(".mp3"), "", "隐藏文件名不是扩展名");
});
