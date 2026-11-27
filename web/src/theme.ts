/** 主题与密度：持久化到 localStorage，启动时应用到 <html data-theme/density>。 */
export type ThemeMode = "light" | "dark" | "system";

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
  applyDensity(getDensity());
  window.addEventListener?.("storage", (e) => {
    if (e.key === "mt.theme" || e.key === null) applyTheme(getTheme());
  });
  mq().addEventListener?.("change", () => {
    if (getTheme() === "system") applyTheme("system");
  });
}