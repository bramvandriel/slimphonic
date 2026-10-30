"""Fetches only the SFZ text files (no samples) of the sfzinstruments drum
kits on GitHub, the corpus `crates/sfz`'s ignored `corpus_report` test
reads. Not committed: several are CC-BY, and the corpus is about 12 MB.

Usage: python3 -I tools/sfz_corpus/fetch.py OUT_DIR
       SFZ_CORPUS=OUT_DIR cargo test --release corpus -- --ignored --nocapture
       (in crates/sfz)"""
import json, os, sys, urllib.request
out = sys.argv[1]
repos = ["virtuosity_drums", "body_percussion", "karoryfer.frankensnare", "karoryfer.unruly-drums",
         "karoryfer.big-rusty-drums", "karoryfer.swirly-drums", "DrumGizmo.DRSKit",
         "DrumGizmo.MuldjordKit", "WilkinsonAudio.NakedDrums", "SMDrums"]
TEXT = (".sfz", ".sfzh", ".txt", ".inc", ".md")
for repo in repos:
    meta = json.load(urllib.request.urlopen(f"https://api.github.com/repos/sfzinstruments/{repo}"))
    branch = meta["default_branch"]
    tree = json.load(urllib.request.urlopen(
        f"https://api.github.com/repos/sfzinstruments/{repo}/git/trees/{branch}?recursive=1"))
    paths = [t["path"] for t in tree["tree"] if t["type"] == "blob" and t["path"].lower().endswith(TEXT)
             and t.get("size", 0) < 2_000_000]
    n = 0
    for p in paths:
        dest = os.path.join(out, repo, p)
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        url = f"https://raw.githubusercontent.com/sfzinstruments/{repo}/{branch}/" + urllib.request.quote(p)
        with urllib.request.urlopen(url) as r, open(dest, "wb") as f:
            f.write(r.read())
        n += 1
    print(repo, branch, n, "files", flush=True)
