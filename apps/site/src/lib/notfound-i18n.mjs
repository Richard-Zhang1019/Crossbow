// Resolve 404 page display language on static hosts:
// 1. Explicit /zh or /zh/* URL prefix -> "zh"
// 2. Explicit /404 URL -> "en"
// 3. Saved user preference in localStorage ("crossbow.site.language")
// 4. Browser navigator.language fallback
export function resolveNotFoundLang({
  pathname = "/",
  base = "",
  savedLang = null,
  browserLang = "",
} = {}) {
  const normBase = String(base || "").replace(/\/+$/, "");
  const raw = String(pathname || "/");
  const rel =
    normBase && (raw === normBase || raw.startsWith(`${normBase}/`))
      ? raw.slice(normBase.length) || "/"
      : raw;
  const trimmed = rel.replace(/\/+$/, "") || "/";
  if (trimmed === "/zh" || trimmed.startsWith("/zh/")) return "zh";
  if (trimmed === "/404") return "en";
  if (typeof savedLang === "string" && savedLang) {
    return savedLang.toLowerCase().startsWith("zh") ? "zh" : "en";
  }
  return String(browserLang || "")
    .toLowerCase()
    .startsWith("zh")
    ? "zh"
    : "en";
}
