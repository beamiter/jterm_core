# Independent composition control reproduction

Exact SGR-stage native-target full-state adapter SHA `b92b5e81baa7574884fea35dc05b8a1b519b34c326eecd0422a48f5a9c9bcf67` versus performance-integrated adapter SHA `35f1e4ae25e482877ee96be1ff0d2b8b1ee5dbd0956dd9bbd846e500df9fbad0`. These images contain multiple integration differences; this is not an emoji-only source ablation. No source edits were made by this assay.

CPU18 (same E core for both images),16 alternating paired trials,16MiB targets,exact same representative fixture bytes as root's broad control panel. Internal processCPU feed clocks exclude post-feed frame/history projection and stdout. The adapters provide full text/physical-column/style/background projections, all equal on every trial. This strengthens the separately collected sparse-checksum/childCPU panel, whose scope includes post-feed work. It is not an absolute-rate comparison against CPU28.

| Fixture | Integrated throughput change versus stage |
| --- | ---: |
| Retained ASCII |−0.51%|
| Retained CJK |−3.96%|
| Retained styled scroll |−6.56%|
| Sustained ASCII |−0.27%|
| Sustained CJK |−4.19%|
| Mixed emoji history |+1.15%|
| Mixed emoji redraw |−0.61%|

Broad CJK/styled-scroll losses are reproducible inside feed. The worst styled-scroll fixture has53,255 bytes and **zero non-ASCII bytes** (SHA `648df0004cb784319392a301f0342275d9f525fcc9baf1d8b72f080315af6093`). Runtime UTF8/emoticon admission cannot execute on that input. Thus extra runtime work in that admission is not an explanation for this ASCII regression. Other integrated archive changes or compiler/layout composition remain possible; this pair does not separate them. An exact integrated source ablation would be needed to assign source ownership. No minimized emoji variant is justified by this assay alone.

`fixtures.zip` preserves all exact bytes and history-limit manifest (473-row reset-style fixtures,1024-row sustained fixtures,0 for redraw). `fullstyled-e18.json.gz` retains all feedCPU samples and checks. Source/generator and binary identities are in provenance. Reproduce after extracting the fixtures:

```sh
python3 replay.py --repo REPO --stage STAGE --combined COMBINED \
  --fixtures FIXTURE_DIRECTORY --cpu 18 --mib 16 --trials 16 --output fresh.json.gz
```

The full-state adapters use the M/R/H/T/K/V schema; sparse `native_peer_ingest` examples use a different six-field schema. An initial direct invocation of the sparse runner with full-state binaries failed before timing and is excluded. No comparison was silently made across adapter schemas.
