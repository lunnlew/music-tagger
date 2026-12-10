/** 主题与密度：持久化到 localStorage，启动时应用到 <html data-theme/density>。 */
export type ThemeMode = "light" | "dark" | "system";

/** 配色方案（色相轴）：与明暗轴正交。值来自 design-tokens/tokens/config.json 的 order。 */
export type Skin = "yuebai" | "xuanzhi" | "primer" | "yanzhi" | "zhuqing" | "material";

export const SKINS: { id: Skin; label: string; swatch: string }[] = [
  { id: "yuebai", label: "月白 · 靛青", swatch: "#1661AB" },
  { id: "xuanzhi", label: "宣纸 · 赭石", swatch: "#862617" },
  { id: "primer", label: "Primer 蓝", swatch: "#0969DA" },
  { id: "yanzhi", label: "胭脂", swatch: "#9D2933" },
  { id: "zhuqing", label: "竹青", swatch: "#5E7A4E" },
  { id: "material", label: "Material 3", swatch: "#6750A4" },
];

const isSkin = (v: string | null): v is Skin => !!v && SKINS.some((s) => s.id === v);

export function getSkin(): Skin {
  const v = localStorage.getItem("mt.skin");
  return isSkin(v) ? v : "yuebai";
}

export function applySkin(skin: Skin) {
  document.documentElement.dataset.skin = skin;
}

export function setSkin(skin: Skin) {
  localStorage.setItem("mt.skin", skin);
  applySkin(skin);
}

const mq = () => window.matchMedia("(prefers-color-scheme: dark)");

export function resolveTheme(mode: ThemeMode): "light" | "dark" {
  return mode === "system" ? (mq().matches ? "dark" : "light") : mode;
}

const colorSchemeMeta = () => document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');

export function applyTheme(mode: ThemeMode) {
  document.documentElement.dataset.theme = resolveTheme(mode);
  // meta 是原生 UI（滚动条/表单控件）的真值；system 让浏览器跟随系统偏好。
  const meta = colorSchemeMeta();
  if (meta) meta.content = mode === "system" ? "light dark" : mode;
}

export function getTheme(): ThemeMode {
  const v = localStorage.getItem("mt.theme");
  return v === "dark" || v === "light" || v === "system" ? v : "dark"; // 方向 A：深色为默认
}

export function setTheme(mode: ThemeMode) {
  localStorage.setItem("mt.theme", mode);
  applyTheme(mode);
}

export type Density = "compact" | "normal";

export function applyDensity(d: Density) {
  document.documentElement.dataset.density = d;
}

export function getDensity(): Density {
  return localStorage.getItem("mt.density") === "compact" ? "compact" : "normal";
}

export function setDensity(d: Density) {
  localStorage.setItem("mt.density", d);
  applyDensity(d);
}

/** 启动时调用一次：应用主题/密度，并跟随系统主题变化。 */
export function bootTheme() {
  applyTheme(getTheme());
  applySkin(getSkin());
  applyDensity(getDensity());
  window.addEventListener?.("storage", (e) => {
    if (e.key === "mt.theme" || e.key === null) applyTheme(getTheme());
    if (e.key === "mt.skin" || e.key === null) applySkin(getSkin());
  });
  mq().addEventListener?.("change", () => {
    if (getTheme() === "system") applyTheme("system");
  });
}