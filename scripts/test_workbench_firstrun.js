// Browser test (U8): the first-run explanation on a thin snapshot and the Unassigned list. Run by hand:  node scripts/test_workbench_firstrun.js
const { chromium } = require("playwright");
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");

const make = (over) => Object.assign({
  schema: "portfolio-workbench-v2",
  scope: { readable_sources: 135, knowledge: "k", effective: "e", stale_before: "s" },
  projects: [{ id: "p1", label: "One", kind: "repository" }], details: [], capabilities: [], duplicates: [], consolidation: [], priorities: [],
  partial: true, truncated: false,
  sources: [{ id: "registry", label: "Registry", kind: "registry", observed_at: null, cutoff: "k", state: "partial", gaps: ["the registry declares a whole-registry gap"] }],
  activity: { source: null, items: [], truncated: false }, knowledge: { documents: null, memories: null, candidates: null },
  proposals: { history: null, recommendations: null, owner_decisions: null }, whatif: null, evidence: null,
}, over);

async function overview(browser, bundle) {
  const template = fs.readFileSync(path.join(__dirname, "..", "web", "workbench", "index.html"), "utf8");
  const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "wb-")), "page.html");
  fs.writeFileSync(file, template.replace("null /*BUNDLE*/", JSON.stringify(bundle).replace(/</g, "\\u003c")));
  const page = await browser.newPage(); const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  await page.goto("file://" + file);
  const text = await page.locator("#detail").innerText(); await page.close();
  assert.deepStrictEqual(errors, []);
  return text;
}

(async () => {
  const browser = await chromium.launch();
  const thin = await overview(browser, make({}));
  assert(thin.includes("Why this snapshot looks empty") && thin.includes("sync, extract, policy and publish"), "thin snapshot explains");
  assert(thin.includes("No derived source was named") && thin.includes("SOURCES_JSON") && thin.includes("usually an incomplete sync"), "sources and gap explained");
  const rich = await overview(browser, make({ partial: false, projects: [{ id: "a", label: "A", kind: "project" }, { id: "b", label: "B", kind: "project" }],
    sources: [{ id: "registry", label: "Registry", kind: "registry", observed_at: null, cutoff: "k", state: "complete", gaps: [] }, { id: "act", label: "Activity", kind: "activity", observed_at: "2026-12-01T00:00:00Z", cutoff: null, state: "complete", gaps: [] }] }));
  assert(!rich.includes("Why this snapshot looks empty"), "no explanation on a populated snapshot");
  const none = await overview(browser, make({ unassigned: null }));
  assert(none.includes("No board directory source was named") && !none.includes("unassigned ("), "null is not everything unassigned");
  const rows = [{ repository: "o/a", state: "assigned", projects: ["Alpha"] }, { repository: "o/b", state: "unverified", projects: ["Beta", "Gamma"] }, { repository: "o/c", state: "unassigned" }];
  const some = await overview(browser, make({ unassigned: { source: "registry", repositories: rows } }));
  assert(some.includes("unassigned (1)") && some.includes("unverified (1)") && some.includes("assigned (1)") && some.includes("o/c") && some.includes("Beta, Gamma"), "rows grouped by state");
  assert(some.indexOf("unassigned (1)") < some.indexOf("unverified (1)"), "unassigned first");
  const empty = await overview(browser, make({ unassigned: { source: "registry", repositories: [] } }));
  assert(empty.includes("No visible repositories to check"), "empty list is real");
  await browser.close(); console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
