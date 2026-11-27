# scanstation fork: build, test, package, deploy

Runbook for turning branch `scanstation` of `toddbony/readur` into the Readur that runs
on **LXC 104** (`readur`, 192.168.1.211). Written 2026-11-27 for the v3.1.5 merge; reuse
it for later rebases.

**Rules**
- **dev01 builds. 104 only runs.** Never `cargo build` on 104.
- **104 gets a `.deb`**, never a copied binary. Version: `<upstream>+scanstation<N>`
  (this round: `3.1.5+scanstation1`).
- **Database migrations are one-way.** No install on 104 without a fresh `readur` dump.
- Fixes found during testing are committed **on dev01**. When the build is accepted,
  dev01 pushes and tags; the Mac checkout (`~/Code/GitHub/readur`) pulls **last**.

## What this branch carries on top of upstream

| Commit (subject) | Why | Upstream status |
|---|---|---|
| feat(documents): PATCH /api/documents/{id} rename (+ 2 import fixes) | classifier + `rename_document` MCP tool | not upstream |
| fix(ocr): try the embedded text layer before rasterising | born-digital PDFs with a logo were tesseract'd (48/49 docs) | not upstream; PR candidate |
| fix(ocr): garbage gate measures non-whitespace chars | sparse tables (paystubs) rejected | not upstream; PR candidate |
| chore(lint): ratchet enhanced.rs baseline | keeps upstream's file-length CI green | ours |
| feat(ocr): post-OCR webhook (claim-guarded rewrite) | wakes `intakectl hook` on 127.0.0.1:47101 | not upstream |
| build(deb) + this runbook | packaging | ours |

Rollback point for the pre-merge build: tag `v2.9.2-scanstation-live` (= `d2aae35`).

---

## 1. dev01 prerequisites (one time)

```sh
sudo apt install -y build-essential clang pkg-config libssl-dev libarchive-dev \
  libcurl4-openssl-dev libleptonica-dev libtesseract-dev \
  tesseract-ocr tesseract-ocr-eng poppler-utils ocrmypdf ghostscript unpaper pngquant \
  podman dpkg-dev
cargo install cargo-deb --locked
```
- **Rust:** upstream's `.mise/config.toml` pins 1.100; the branch also built and tested
  clean on **1.97** (2026-11-26). Use whatever stable dev01 has; `rustup update` if it fails.
- **Node:** upstream pins **26.13.1** (`.mise/config.toml`). Try dev01's Node first; if
  `npm ci` or `vite build` refuses it, use `mise use node@26.13.1` (or nvm).
- **Swagger UI:** the `utoipa-swagger-ui` build script downloads a zip from github.com.
  dev01 has network, so this should just work. If it is ever blocked:
  `npm pack swagger-ui-dist@5.32.6`, repackage as `swagger-ui-5.32.6/dist/...` in
  `v5.32.6.zip`, and build with `SWAGGER_UI_DOWNLOAD_URL=file:///path/v5.32.6.zip`.
- **Disk:** debug integration-test binaries are ~700 MB **each** (60-plus of them). Check
  `df -h` before running the whole suite; run it in batches if space is tight.

## 2. Get the branch

```sh
git clone git@github.com:toddbony/readur.git ~/src/readur   # first time
cd ~/src/readur
git remote add upstream https://github.com/readur/readur.git 2>/dev/null
git fetch origin && git fetch upstream --tags
git checkout scanstation && git reset --hard origin/scanstation
git log --oneline v3.1.5..HEAD        # expect 9 commits (see table above)
```

## 3. Tests

### 3a. Quick
```sh
python3 scripts/lint-file-length.py
cargo test --lib
```
Baseline from 2026-11-26 (no Docker): 795 passed, 6 failed. The 6 needed Postgres
(`test postgres unavailable ... docker.sock`) and failed identically on plain upstream.
**On dev01 they should pass** once the tests can start Postgres 18:
```sh
systemctl --user enable --now podman.socket
export DOCKER_HOST=unix://$XDG_RUNTIME_DIR/podman/podman.sock
# or: export READUR_TEST_POSTGRES_URL=postgres://...   (an existing throwaway server)
```

### 3b. Integration: the ones that matter for this merge
```sh
# Upstream's issue-439 fixture: an image-only PDF
curl -L -o /tmp/TEST2.pdf https://github.com/user-attachments/files/24381647/TEST2.pdf

cargo test --test integration_pdf_image_detection_tests \
           --test integration_enhanced_ocr_tests \
           --test integration_ocr_pipeline_integration_test \
           --test integration_ocr_corruption_tests \
           --test integration_ocr_claim_tests \
           --test integration_ocr_cancel_tests \
           --test integration_document_routes_tests \
           --test integration_mcp_documents_tests \
           -- --test-threads=2
```
Then the rest of the suite (`cargo test --tests`), in batches if disk is tight.

**Expected failures, and what they mean.** With TEST2.pdf present, two tests in
`integration_pdf_image_detection_tests` will probably fail:
`test_image_pdf_uses_image_based_ocr` and `test_issue_439_regression_image_pdf_not_garbage`
(check 3). They assert the image path's *label*. With our text-layer-first patch, an
image-only PDF goes to `extract_pdf_text_quick`, whose second strategy
(`ocrmypdf --skip-text --sidecar`) **OCRs the text-less pages** and returns the text
under the label `PDF text extraction (pdftotext)` with a hardcoded confidence of 95.0.
The text is correct (verified 2026-11-26 with a generated scan); the label and
confidence are not. **The live build already behaves this way.**

If those are the only failures, this is a decision for Todd, not a blocker. Options:
1. Accept and mark the two tests as known (lowest risk; same behaviour as today).
2. Make the quick path label it honestly (`ocrmypdf --sidecar`), with no real confidence.
3. Restrict the quick path to `pdftotext` so scans go through pdftoppm + tesseract
   (real per-page confidence and progress), which is what the text-layer commit's own
   message claims happens. This changes how every scan is OCR'd, so it needs its own
   burst test.

⚠️ Related: `SCANSTATION.md` in the Mac checkout says `ocr_confidence == 95.0` is a
reliable fingerprint for "text layer preserved". **It is not**: scans also report 95.0.
Don't build classifier or audit logic on it.

## 4. Burst test on a throwaway Readur (proves the OCR race fix)

The bug: PDFs uploaded within about a second of each other got each other's text
(temp files named by pid+ms; v2.9.2 also ran 15 OCR workers whatever
`CONCURRENT_OCR_JOBS` said). Fixed upstream in v3.1.4.

```sh
# Throwaway Postgres 18
podman run -d --name readur-burst-db -e POSTGRES_PASSWORD=burst -e POSTGRES_DB=readur \
  -p 127.0.0.1:55432:5432 docker.io/library/postgres:18

# Throwaway Readur from the release build (step 5 builds it); run from the repo root so
# ./frontend/dist is found
mkdir -p /tmp/burst/{uploads,watch}
DATABASE_URL=postgres://postgres:burst@127.0.0.1:55432/readur \
JWT_SECRET=$(openssl rand -hex 32) SERVER_ADDRESS=127.0.0.1:18000 \
UPLOAD_PATH=/tmp/burst/uploads WATCH_FOLDER=/tmp/burst/watch \
CONCURRENT_OCR_JOBS=4 \
./target/release/readur
```
- Run the burst at **`CONCURRENT_OCR_JOBS=4`**, deliberately higher than production's 1, so
  the race would have room to happen. Production stays at 1.
- Create a user and an API key in the UI (http://127.0.0.1:18000), then upload the
  **24 NV Energy statements at once** (originals from the Mac):
  ```sh
  for f in nvenergy/*.pdf; do
    curl -s -H "Authorization: Bearer $KEY" -F "file=@$f" \
      http://127.0.0.1:18000/api/documents >/dev/null &
  done; wait
  ```
- **Pass criteria.** Wait for all 24 to reach OCR completed, then for every document:
  1. Its stored text matches its own file. NV Energy statements are born-digital, so
     compare the stored OCR text (`GET /api/documents/{id}/ocr`) with
     `pdftotext -layout <original> -` (whitespace-normalised: identical).
  2. One statement period per document; `Page N of M` never exceeds the file's page count.
  3. No `[OCR skipped` anywhere.
  4. Repeat once more (fresh database) to be sure; the old bug hit ~1 in 20.
- Then tear down: `podman rm -f readur-burst-db; rm -rf /tmp/burst`.

## 5. Build the release and the .deb

```sh
cd frontend && npm ci && npm run build && cd ..
cargo build --release
cargo deb --no-build --deb-version 3.1.5+scanstation1 \
  --maintainer "Todd Bony <todd.bony@icloud.com>"
ls -l target/debian/
dpkg-deb -I target/debian/readur_3.1.5+scanstation1_amd64.deb
dpkg-deb -c target/debian/readur_3.1.5+scanstation1_amd64.deb | grep -E 'usr/bin/readur|frontend/dist/index.html|readur.service'
```
The burst test (step 4) can use `target/release/readur` from this build.

## 6. Deploy to 104 (first install replaces the hand-built /opt/readur)

**Before anything, on 104:**
```sh
dpkg -l | grep -i readur                          # expect nothing (first package)
systemctl cat readur > /root/readur.service.pre-deb
systemctl show readur -p FragmentPath -p DropInPaths
grep -n -i -E 'Environment=|WorkingDirectory|ExecStart|Nice|CPU|Memory' /root/readur.service.pre-deb
```
- If the old unit sets `READUR_OCR_WEBHOOK_URL` (or anything not in `/etc/readur.env`),
  carry it into `/etc/systemd/system/readur.service.d/local.conf`
  (template: `/usr/share/doc/readur/local.conf.example`). **If the webhook is lost,
  `intaked` falls back to its 15-minute sweep: nothing breaks, it just gets slow.**
- If the old unit is `/etc/systemd/system/readur.service`, it **overrides** the packaged
  `/usr/lib/systemd/system/readur.service`. Move it aside during cutover (below).

**Database dump (migrations are one-way):** run db01's `pg-backup` for `readur` now and
confirm the new dump exists, or `pg_dump -Fc readur > readur-pre-3.1.5.dump` on db01.
Note the time.

**Cutover:**
```sh
mkdir -p /root/readur-debs && cp readur_3.1.5+scanstation1_amd64.deb /root/readur-debs/
systemctl stop readur
mv /etc/systemd/system/readur.service /root/readur.service.unit-file.pre-deb  # if it exists
mkdir -p /etc/systemd/system/readur.service.d                                  # + local.conf if needed
apt install /root/readur-debs/readur_3.1.5+scanstation1_amd64.deb             # resolves deps
systemctl daemon-reload
systemctl cat readur          # check: ExecStart=/usr/bin/readur, WorkingDirectory=/usr/share/readur, drop-in present
systemctl enable --now readur
journalctl -u readur -f
```
**Verify:**
- Journal: migrations applied (12 new since v2.9.2), static files found at
  `frontend/dist`, OCR concurrency logged as **1**.
- UI at http://192.168.1.211:8000 loads; log in; open a document by
  `/documents/<uuid>`.
- Rename through the `readur-personal` MCP `rename_document` (exercises the PATCH route).
- Upload one PDF; `intakectl hook` logs the webhook within seconds (not on the 15-min sweep).
- Five new labels per account (Important, To Review, Archive, Work, Personal) from the
  per-user-labels migration: delete them; `Personal` collides with `owner:personal`.

**Retire the old tree once accepted:** `mv /opt/readur /opt/readur.pre-deb`, and delete it
after a week of clean running. (`/opt/readur` holds the source of v2.9.2 plus the old binary.)

**Rollback:** `systemctl stop readur`, restore the `readur` database from the
pre-install dump, `apt remove readur`, put the old unit back, start the old
`/opt/readur/target/release/readur`. The package alone cannot roll back a migrated
database.

## 7. Accept, tag, push, sync

```sh
# on dev01, once 104 runs it cleanly
git tag v3.1.5-scanstation1
git push origin scanstation v3.1.5-scanstation1
# on the Mac, LAST
cd ~/Code/GitHub/readur && git pull --ff-only && git fetch --tags
```

## 8. After acceptance

- Bulk OCR retry (`POST /api/documents/ocr/retry/bulk`, or per-document retry) on the
  known-suspect batches: Guild 2026, Cherry, USAA insurance, the Aug 16 EOB import.
  Retry keeps ids, names and labels.
- Turn on the intakectl page-count/consistency check for new ingests.
- Offer the two OCR fixes upstream as separate PRs.
- Close TickTick "Readur 104: make /opt/readur source match the running binary".
