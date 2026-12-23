#!/usr/bin/env python3
"""Verify downloaded weights against the HF API LFS sha256s.

Usage: verify.py <repo-id> <weights-dir> [--include GLOB]...

Fetches https://huggingface.co/api/models/<repo>/tree/main?recursive=true
(HF_API_BASE env overrides the API base, for testing) and checks that
every LFS file's lfs.oid (the sha256 of the file contents) is present
among the files under <weights-dir>. Works for both --local-dir layouts
and HF-cache layouts (symlinks into blobs/ are de-duplicated by real
path). With --include globs, only tree entries matching a glob are
required (for subset downloads such as omni's Q4_K_M set). Exits 1,
listing every mismatch/missing file, on any problem.
"""
import argparse, fnmatch, hashlib, json, os, sys, urllib.request

def fetch_tree(repo, base):
    entries, url = [], f"{base}/models/{repo}/tree/main?recursive=true"
    while url:
        req = urllib.request.Request(url, headers={"User-Agent": "spacewalk-verify-weights"})
        with urllib.request.urlopen(req, timeout=60) as resp:
            entries.extend(json.load(resp))
            link = resp.headers.get("Link", "")
        url = None
        for part in link.split(","):
            if 'rel="next"' in part:
                url = part.split(";")[0].strip().strip("<>")
    return entries

def file_digests(root):
    seen, digests = set(), set()
    for dirpath, _dirs, files in os.walk(root, followlinks=True):
        for name in files:
            path = os.path.join(dirpath, name)
            try:
                real = os.path.realpath(path)
            except OSError:
                continue
            if real in seen:
                continue
            seen.add(real)
            try:
                h = hashlib.sha256()
                with open(real, "rb") as fh:
                    for chunk in iter(lambda: fh.read(1024 * 1024), b""):
                        h.update(chunk)
            except OSError as exc:
                print(f"ERROR: cannot read {path}: {exc}", file=sys.stderr)
                return None
            digests.add(h.hexdigest())
    return digests

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("repo")
    ap.add_argument("weights_dir")
    ap.add_argument("--include", action="append", default=[])
    args = ap.parse_args()

    base = os.environ.get("HF_API_BASE", "https://huggingface.co/api")
    try:
        tree = fetch_tree(args.repo, base)
    except Exception as exc:
        print(f"ERROR: cannot fetch HF tree for {args.repo}: {exc}", file=sys.stderr)
        return 1
    wanted = []
    for entry in tree:
        if "lfs" not in entry:
            continue
        if args.include and not any(fnmatch.fnmatch(entry["path"], pat) for pat in args.include):
            continue
        wanted.append(entry)
    if not wanted:
        print(f"ERROR: no LFS files found for {args.repo} (include={args.include})", file=sys.stderr)
        return 1

    digests = file_digests(args.weights_dir)
    if digests is None:
        return 1
    missing = [e for e in wanted if e["lfs"]["oid"] not in digests]
    if missing:
        print(f"VERIFY FAILED: {len(missing)}/{len(wanted)} LFS files missing or corrupt in {args.weights_dir}:",
              file=sys.stderr)
        for e in missing:
            print(f"  {e['path']} (sha256 {e['lfs']['oid']}, {e.get('size', e['lfs'].get('size'))} bytes)", file=sys.stderr)
        return 1
    print(f"verified {len(wanted)} LFS files in {args.weights_dir} against {args.repo} tree")
    return 0

if __name__ == "__main__":
    sys.exit(main())
