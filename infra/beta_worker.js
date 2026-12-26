// bible-beta: serves the static SvelteKit build (assets). Unknown paths fall back to index.html via
// not_found_handling = "single-page-application", so deep links (/read/..., /eval) work.
// The beta is public but stays out of search engines: /robots.txt disallows every crawler and every
// response carries X-Robots-Tag: noindex (also for crawlers that ignore robots.txt). The Worker runs
// before the asset store (assets.config.run_worker_first in beta.tf), so no file skips the header.
// Cloudflare may prepend its own managed block ("User-agent: * / Allow: /", tied to the zone's
// AI-crawler settings). A crawler obeys the group naming it over "*", so the search engines are
// listed by name; "*" covers the rest, and the noindex header backs it all up.
const CRAWLERS = [
  "Googlebot", "Googlebot-Image", "Googlebot-News", "Googlebot-Video", "Storebot-Google",
  "Bingbot", "BingPreview", "msnbot", "Applebot", "DuckDuckBot", "YandexBot", "Slurp",
  "Baiduspider", "SeznamBot", "Qwantbot", "Yeti", "Sogou web spider", "Exabot",
  "facebookexternalhit", "Twitterbot", "LinkedInBot",
];
const ROBOTS = CRAWLERS.map((ua) => `User-agent: ${ua}\nDisallow: /\n`).join("\n") + "\nUser-agent: *\nDisallow: /\n";
const NOINDEX = "noindex, nofollow, noarchive, nosnippet, noimageindex";

export default {
  async fetch(request, env) {
    if (new URL(request.url).pathname === "/robots.txt") {
      return new Response(ROBOTS, {
        headers: { "Content-Type": "text/plain; charset=utf-8", "X-Robots-Tag": NOINDEX },
      });
    }
    const res = await env.ASSETS.fetch(request);
    const out = new Response(res.body, res);
    out.headers.set("X-Robots-Tag", NOINDEX);
    return out;
  },
};
