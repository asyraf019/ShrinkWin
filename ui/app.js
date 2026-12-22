// ShrinkWin 2.0 frontend.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const { open } = window.__TAURI__.dialog;

const $ = (id) => document.getElementById(id);
window.__err = null;
window.addEventListener("error", (e) => { window.__err = String(e.message || e.error); });
window.addEventListener("unhandledrejection", (e) => { window.__err = String(e.reason); });
const state = {
  files: [],
  roots: [],
  settings: null,
  results: [],
  lastOut: "",
  running: false,
  previewCache: new Map(),
};

/* ---------------- helpers ---------------- */

function fmtBytes(b) {
  if (!b) return "0 B";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0, v = b;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  const d = i === 0 ? 0 : v >= 100 ? 0 : v >= 10 ? 1 : 2;
  return Number(v.toFixed(d)) + " " + u[i];
}

function toast(msg, ms = 2600) {
  const t = $("toast");
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toast._t);
  toast._t = setTimeout(() => (t.hidden = true), ms);
}

function kindLabel(k) {
  return { jpeg: "JPEG", png: "PNG", heic: "HEIC", video: "Video", other: "File" }[k] || "File";
}

/* ---------------- theme ---------------- */

function setTheme(mode) {
  document.body.dataset.theme = mode;
  $("themeBtn").textContent = mode === "dark" ? "Switch to light" : "Switch to dark";
  localStorage.setItem("sw-theme", mode);
}
setTheme(localStorage.getItem("sw-theme") || (window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"));
$("themeBtn").onclick = () => setTheme(document.body.dataset.theme === "dark" ? "light" : "dark");

/* ---------------- nav ---------------- */

document.querySelectorAll(".navbtn").forEach((b) => {
  b.onclick = () => {
    document.querySelectorAll(".navbtn").forEach((x) => x.classList.remove("active"));
    document.querySelectorAll(".page").forEach((p) => p.classList.remove("active"));
    b.classList.add("active");
    $("page-" + b.dataset.page).classList.add("active");
    if (b.dataset.page === "watch") renderWatch();
  };
});

/* ---------------- settings ---------------- */

function readSettings() {
  return {
    preset: document.querySelector(".preset.active")?.dataset.preset || "archive",
    custom_quality: +$("quality").value,
    custom_distance: +$("distance").value,
    use_distance: $("qualityMode").value === "distance",
    output_format: $("outFormat").value,
    strip_metadata: $("stripMeta").checked,
    target_size_kb: +$("targetSize").value || 0,
    smart_resize: $("smartResize").checked,
    dest: state.settings.dest || "",
    replace_originals: $("replaceOriginals").checked,
    open_when_done: $("openWhenDone").checked,
    watch_folders: state.settings.watch_folders || [],
    video_enabled: $("videoOn").checked,
    video_crf: +$("crf").value,
  };
}

function applySettings(s) {
  state.settings = s;
  const set = (id, v) => { const el = $(id); if (el) el.value = v; };
  const chk = (id, v) => { const el = $(id); if (el) el.checked = !!v; };
  document.querySelectorAll(".preset").forEach((p) => p.classList.toggle("active", p.dataset.preset === s.preset));
  set("quality", s.custom_quality); $("qualityOut").textContent = s.custom_quality;
  set("distance", s.custom_distance); $("distanceOut").textContent = (+s.custom_distance).toFixed(1);
  set("qualityMode", s.use_distance ? "distance" : "quality");
  set("outFormat", s.output_format || "keep");
  set("targetSize", s.target_size_kb || 0);
  set("crf", s.video_crf); $("crfOut").textContent = s.video_crf;
  chk("stripMeta", s.strip_metadata);
  chk("smartResize", s.smart_resize);
  chk("replaceOriginals", s.replace_originals);
  chk("openWhenDone", s.open_when_done);
  chk("videoOn", s.video_enabled);
  if (s.dest) $("dest").value = s.dest;
  updateQualityMode();
}

function updateQualityMode() {
  const isDist = $("qualityMode").value === "distance";
  $("distance").parentElement.style.display = isDist ? "" : "none";
  $("quality").parentElement.style.display = isDist ? "none" : "";
}

function persist() {
  if (!state.settings) return;
  const s = readSettings();
  state.settings = s;
  updateStart();
  invoke("save_settings", { s }).catch(() => {});
  invoke("set_watch", { settings: s }).catch(() => {});
}

/* ---------------- queue ---------------- */

const page = name => document.querySelector(`.navbtn[data-page="${name}"]`).click();
const text = (id,value) => $(id).textContent=value;
const empty = () => ({count:0,before:0,saved:0,kept:0,failed:0});
let lifetime=JSON.parse(localStorage.getItem('sw-stats') || 'null') || empty();
let stats=empty(), rows=new Map(), batch=[], results=new Map();
function reset(){
  state.files=[]; state.roots=[]; state.finished=false; state.results=[];
  state.previewCache.clear(); state.lastOut=''; stats=empty(); results.clear();
  $('compare').hidden=true; $('cmpEmpty').hidden=false;
}
function updateStart(){
  const n=state.files.length, busy=state.running, done=state.finished, run=busy||done;
  const s=n?stats:lifetime, pct=s.before?Math.round(100*s.saved/s.before):0;
  const repl=$('replaceOriginals').checked, dest=state.settings?.dest;
  const [value,unit]=fmtBytes(n&&!run?state.total:s.saved).split(' ');
  $('amount').innerHTML=`${value} <span>${unit}</span>`;
  text('scope',!n?'Saved so far':run?'This run':'Selected');
  text('status',busy?`Compressing ${Math.min(n,s.count+1)} / ${n}`:done&&s.count<n?'Stopped':n&&!run?'Ready to compress':s.count?`${pct}% smaller`:'No runs yet');
  $('meter').classList.toggle('busy',busy);
  const fill=busy?100*s.count/n:pct;
  $('arc').style.strokeDasharray=`${fill} 100`;
  $('arc').style.opacity=fill?1:0;
  $('share').hidden=!!busy||!s.count;
  text('count',busy||done&&s.count<n?`${s.count}/${n}`:n||s.count);
  text('percent',`${pct}%`);
  text('extra',n?s.kept:state.settings?.watch_folders.length||'Off');
  text('extraLabel',n?'Already small':'Watched'); $('third').disabled=!!n;
  $('third').querySelector('path').setAttribute('d',n?'M4 12l5 5 11-11':'M2 12Q12 -2 22 12Q12 26 2 12M15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0');
  $('dropzone').hidden=!!n; $('queuePanel').hidden=!n; $('batch').hidden=!!busy;
  $('actions').hidden=!n; $('startBtn').hidden=!!run; $('cancelBtn').hidden=!busy;
  $('clearQueue').hidden=!!busy; $('openOut').hidden=!done||!state.lastOut;
  $('where').disabled=!!run; $('where').title=dest||'';
  text('where',done?`${s.failed} failed · ${s.kept} unchanged`:busy?'Saving on this device':repl?'Replace originals':dest?`Copies: ${dest}`:'Choose output folder…');
  text('startBtn',repl?'Replace':dest?'Compress':'Choose folder');
  text('quick',document.querySelector('.preset.active .pname').textContent);
  $('safety').classList.toggle('warning',repl);
  text('safety',repl?'Originals may be overwritten permanently.':done?'Select a compressed photo to compare. Drop files for a new batch.':'Compressed copies keep your originals intact.');
  document.querySelectorAll('#page-settings input,#page-settings select,.preset,#pickDest').forEach(el=>el.disabled=busy);
}
$('share').onclick=async()=>{
  const s=state.files.length?stats:lifetime;
  try{await navigator.clipboard.writeText(`ShrinkWin: ${fmtBytes(s.saved)} saved · ${s.count} files · ${$('percent').textContent} smaller`);toast('Summary copied');}catch{toast('Clipboard unavailable');}
};
$('third').onclick=()=>page('watch'); $('quick').onclick=()=>page('settings');
$('where').onclick=()=>$('replaceOriginals').checked?page('settings'):$('pickDest').click();
$('add').onclick=()=>$('pickFiles').click(); $('folders').onclick=()=>$('pickFolder').click();
const thumbs=new IntersectionObserver(entries=>{
  for(const entry of entries) if(entry.isIntersecting){
    const el=entry.target; thumbs.unobserve(el); loadThumb(el.dataset.path,el);
  }
});
function paint(f){
  const row=rows.get(f.path), result=row.querySelector('.result'), r=results.get(f.path);
  const active=state.running&&batch[stats.count]?.path===f.path;
  result.className='result';
  result.textContent=active?'Compressing':state.finished?'Stopped':'Waiting';
  if(active) result.classList.add('working');
  if(!r) return;
  row.title=r.note||f.path;
  if(!r.ok||!r.after){result.textContent='Failed'; result.classList.add('failed');return;}
  if(r.after>=r.before){result.textContent='Unchanged';return;}
  row.querySelector('.size').textContent=`${fmtBytes(r.before)} → ${fmtBytes(r.after)}`;
  result.textContent=`−${Math.round(100*(1-r.after/r.before))}%`; result.classList.add('saving');
  if(f.kind!=='video'&&r.path!==r.out_path){
    row.tabIndex=0;row.setAttribute('role','button'); row.title='Compare · '+f.path;
    row.onclick=()=>showCompare(r); row.onkeydown=ev=>{if(ev.key==='Enter')row.click();};
  }
}
function renderQueue(){
  rows.clear(); thumbs.disconnect(); $('queue').replaceChildren();
  const files=[...state.files], sort=$('sortBy').value;
  if(sort==='size')files.sort((a,b)=>b.size-a.size);
  else files.sort((a,b)=>a[sort].localeCompare(b[sort]));
  state.total=files.reduce((v,f)=>v+f.size,0);
  if(!state.running&&!state.finished)batch=files;
  for(const f of files){
    const row=document.createElement('div');row.className='qrow';row.title=f.path;
    row.innerHTML='<span class="thumb"></span><span class="qname"></span><span class="size"></span><span class="result"></span>';
    const thumb=row.firstChild; thumb.textContent=kindLabel(f.kind);thumb.dataset.path=f.path;
    if(f.kind!=='video')thumbs.observe(thumb);
    row.children[1].textContent=f.name;row.children[2].textContent=fmtBytes(f.size);
    if(!state.running&&!state.finished){
      const btn=document.createElement('button'); btn.title='Remove '+f.name;btn.textContent='×';
      btn.onclick=()=>{state.files=state.files.filter(x=>x!==f);if(!state.files.length)reset();renderQueue();};row.append(btn);
    }
    rows.set(f.path,row);$('queue').append(row);paint(f);
  }
  updateStart();
}
async function loadThumb(path,el){
  try{
    const b64=state.previewCache.get(path)||await invoke('preview',{path,max:100});
    if(!el.isConnected)return;
    state.previewCache.set(path,b64);el.textContent='';el.style.backgroundImage=`url(data:image/jpeg;base64,${b64})`;
  }catch{/* Keep format label */}
}
listen('tauri://drag-enter',()=>$('dropzone').classList.add('over'));
listen('tauri://drag-leave',()=>$('dropzone').classList.remove('over'));
listen('tauri://drag-drop',ev=>{
  $('dropzone').classList.remove('over');if(state.running)return toast('Wait for this batch to finish');
  page('compress');addPaths(ev.payload.paths).catch(err=>toast(String(err)));
});
async function addPaths(paths) {
  if (state.running || !paths.length) return;
  const found = await invoke("scan", { paths });
  if(state.running) return;
  if(state.finished) reset();
  const seen = new Set(state.files.map((f) => f.path));
  let added = 0;
  found.forEach((f) => {
    if (!seen.has(f.path)) { seen.add(f.path); state.files.push(f); added++; }
  });
  paths.forEach((p) => { if (!state.roots.includes(p)) state.roots.push(p); });
  renderQueue();
  toast(added ? `Added ${added} file${added === 1 ? "" : "s"}` : "No new supported files found");
}

/* ---------------- pickers ---------------- */

$("pickFolder").onclick = async () => {
  const p = await open({ directory: true, multiple: true, title: "Choose folders to compress" });
  if (p) addPaths(Array.isArray(p) ? p : [p]);
};

$("pickFiles").onclick = async () => {
  const p = await open({
    multiple: true,
    title: "Choose photos or videos",
    filters: [{ name: "Media", extensions: ["jpg", "jpeg", "png", "heic", "heif", "mp4", "mov", "m4v"] }],
  });
  if (p) addPaths(Array.isArray(p) ? p : [p]);
};

$("scanBig").onclick = async () => {
  const p = await open({ directory: true, title: "Find the biggest files in…" });
  if (!p) return;
  const big = await invoke("biggest", { path: p, limit: 200 });
  if(state.running) return;
  if(state.finished) reset();
  const seen = new Set(state.files.map((f) => f.path));
  big.forEach((f) => { if (!seen.has(f.path)) state.files.push(f); });
  if (!state.roots.includes(p)) state.roots.push(p);
  renderQueue();
  toast(`Added ${big.length} largest files`);
};

$("pickDest").onclick = async () => {
  const p = await open({ directory: true, title: "Save compressed copies to" });
  if (!p) return;
  state.settings.dest = p;
  $("dest").value = p;
  persist();
  updateStart();
};

$("sortBy").onchange = renderQueue;
$("clearQueue").onclick = () => { reset(); renderQueue(); };
$("replaceOriginals").onchange = () => { updateStart(); persist(); };

/* ---------------- presets ---------------- */

document.querySelectorAll(".preset").forEach((p) => {
  p.onclick = () => {
    document.querySelectorAll(".preset").forEach((x) => x.classList.remove("active"));
    p.classList.add("active");
    persist();
  };
});

/* ---------------- settings inputs ---------------- */

["quality", "distance", "crf"].forEach((id) => {
  const el = $(id);
  el.oninput = () => { $(id + "Out").textContent = id === "distance" ? (+el.value).toFixed(1) : el.value; persist(); };
});
$("qualityMode").onchange = () => { updateQualityMode(); persist(); };
["outFormat", "stripMeta", "smartResize", "openWhenDone", "videoOn"].forEach((id) => {
  $(id).onchange = persist;
});
$("targetSize").onchange = persist;

$('startBtn').onclick=async()=>{
  if(state.running||!state.files.length)return;
  const settings=readSettings();
  if(!settings.replace_originals&&!settings.dest)return $('pickDest').click();
  if(settings.replace_originals&&!confirm('This can permanently overwrite the selected originals. There is no guaranteed recovery. Continue?'))return;
  state.running=true; $('cancelBtn').disabled=false; text('cancelBtn','Stop');renderQueue();
  try{await invoke('start_job',{files:batch,roots:state.roots,settings});}
  catch(err){state.running=false;renderQueue();toast(String(err));}
};
$('cancelBtn').onclick=async()=>{
  try{await invoke('cancel_job');if(state.running){text('cancelBtn','Stopping…');$('cancelBtn').disabled=true;}}
  catch(err){toast(String(err));}
};
function record(r){
  if(results.has(r.path))return;
  results.set(r.path,r);stats.count++;
  if(!r.ok||!r.after)stats.failed++;
  else{
    stats.before+=r.before;stats.saved+=Math.max(0,r.before-r.after);
    if(r.after>=r.before)stats.kept++;
    if(!state.lastOut)state.lastOut=r.out_path.slice(0,Math.max(r.out_path.lastIndexOf('\\'),r.out_path.lastIndexOf('/')));
  }
}
listen('item',({payload:r})=>{
  if(!state.running)return;
  record(r);paint(r);const next=batch[stats.count];
  if(next){paint(next);rows.get(next.path).scrollIntoView({block:'nearest'});}
  updateStart();
});
listen('jobdone',({payload})=>{
  if(!state.running)return;
  payload.forEach(record);state.running=false;state.finished=true;state.results=payload;
  for(const k of Object.keys(stats))lifetime[k]+=stats[k];
  renderQueue();$('queue').scrollTop=0;
  localStorage.setItem('sw-stats',JSON.stringify(lifetime));
  if(state.settings.open_when_done&&state.lastOut)$('openOut').click();
});
$('openOut').onclick=()=>invoke('open_folder',{path:state.lastOut}).catch(err=>toast(String(err)));
/* ---------------- compare ---------------- */

async function showCompare(r) {
  document.querySelectorAll(".navbtn").forEach((x) => x.classList.remove("active"));
  document.querySelector('.navbtn[data-page="compare"]').classList.add("active");
  document.querySelectorAll(".page").forEach((p) => p.classList.remove("active"));
  $("page-compare").classList.add("active");
  $("cmpEmpty").hidden = true;
  $("compare").hidden = false;
  $("cmpBeforeSize").textContent = fmtBytes(r.before);
  $("cmpAfterSize").textContent = fmtBytes(r.after);
  const src=state.files.find(f=>f.path===r.path);
  $("cmpBeforeDim").textContent = src?.width ? `${src.width}×${src.height}` : "";
  for(const id of ["cmpBefore","cmpAfter"]) $(id).removeAttribute("src");
  $("cmpAfterDim").textContent = r.width ? `${r.width}×${r.height}` : "";
  try {
    const [a, b] = await Promise.all([
      invoke("preview", { path: r.path, max: 1400 }),
      invoke("preview", { path: r.out_path, max: 1400 }),
    ]);
    $("cmpBefore").src = `data:image/jpeg;base64,${a}`;
    $("cmpAfter").src = `data:image/jpeg;base64,${b}`;
  } catch (e) { toast("Preview failed: " + e); }
  setSplit(50);
}

function setSplit(pct) {
  const p = Math.max(0, Math.min(100, pct));
  document.querySelector(".cmpafter").style.clipPath = `inset(0 0 0 ${p}%)`;
  $("cmpDiv").style.left = p + "%";
}

(function initSplit() {
  const frame = document.querySelector(".cmpframe");
  let dragging = false;
  const move = (e) => {
    if (!dragging) return;
    const r = frame.getBoundingClientRect();
    setSplit(((e.clientX - r.left) / r.width) * 100);
  };
  $("cmpDiv").addEventListener("mousedown", () => (dragging = true));
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", () => (dragging = false));
  frame.addEventListener("click", (e) => {
    const r = frame.getBoundingClientRect();
    setSplit(((e.clientX - r.left) / r.width) * 100);
  });
})();

/* ---------------- watch ---------------- */

async function renderWatch() {
  const list = $("watchList");
  list.innerHTML = "";
  const folders = state.settings?.watch_folders || [];
  if (!folders.length) {
    list.innerHTML = `<li><span class="muted">No folders watched yet.</span></li>`;
    return;
  }
  folders.forEach((f) => {
    const li = document.createElement("li");
    const sp = document.createElement("span");
    sp.textContent = f;
    const rm = document.createElement("button");
    rm.className = "ghost small";
    rm.textContent = "Remove";
    rm.onclick = () => {
      state.settings.watch_folders = folders.filter((x) => x !== f);
      persist();
      renderWatch();
    };
    li.append(sp, rm);
    list.append(li);
  });
}

$("addWatch").onclick = async () => {
  const p = await open({ directory: true, title: "Watch this folder" });
  if (!p) return;
  state.settings.watch_folders = [...(state.settings.watch_folders || []), p];
  persist();
  renderWatch();
  toast("Folder watched");
};

listen("watched", (ev) => {
  const act = $("activity");
  if (act.querySelector(".muted")) act.innerHTML = "";
  const li = document.createElement("li");
  li.innerHTML = `<span></span><span class="muted">new</span>`;
  li.querySelector("span").textContent = ev.payload;
  act.prepend(li);
  toast("New file in a watched folder: " + ev.payload.split(/[\\/]/).pop());
});

/* ---------------- system ---------------- */

async function refreshCtx() {
  const on = await invoke("context_menu_installed");
  $("ctxBtn").textContent = on ? "Remove right-click menu" : "Add right-click menu";
  $("ctxHint").textContent = on
    ? "Right-click menu is on. Right-click any folder in File Explorer and choose Compress with ShrinkWin."
    : "Right-click any folder in File Explorer to start ShrinkWin with that folder.";
}

$("ctxBtn").onclick = async () => {
  const on = await invoke("context_menu_installed");
  try {
    await invoke("set_context_menu", { install: !on });
    await refreshCtx();
    toast(on ? "Right-click menu removed" : "Right-click menu added");
  } catch (e) { toast("Failed: " + e); }
};

$("appdataBtn").onclick = () => invoke("open_folder", { path: "%APPDATA%\\ShrinkWin" }).catch(() => {});

/* ---------------- boot ---------------- */

(async function boot() {
  const tools = await invoke("tool_status");
  $("engines").textContent =
    `jpegli ${tools.jpegli ? "✓" : "✗"} · oxipng ${tools.oxipng ? "✓" : "✗"} · ffmpeg ${tools.ffmpeg ? "✓" : "✗"}`;

  const s = await invoke("get_settings");
  applySettings(s); renderQueue();
  await refreshCtx();

  // Right-click launch passes the folder as an argument.
  const args = await invoke("initial_args");
  const folders = args.filter((a) => !a.startsWith("--"));
  if (folders.length) await addPaths(folders);

  invoke("set_watch", { settings: readSettings() }).catch(() => {});
  window.addEventListener("beforeunload", persist);
})();