# Personal release acceptance

Use the downloaded AppImage and universal APK to check the release on Arch/Wayland/Hyprland
and a physical Realme GT8 Pro. To review before publication, arrange a reviewer
in GitHub's `release-publish` environment before pushing the tag. A tagged run can
publish automatically if GitHub has no review gate.

## 1. Download and prepare the exact candidate

Use the run ID, attempt, artifact ID, and artifact digest from the candidate job
summary. Download that attempt with authenticated GitHub tooling into a new private
directory. Choose a separate evidence directory.

```bash
gh run download "$run_id" --repo "$repository" \
  --name "release-candidate-$run_id-$run_attempt" --dir "$candidate_dir"
RELEASE_CANDIDATE="$candidate_dir" RELEASE_ACCEPTANCE_OUTPUT="$evidence_dir" \
  just release-acceptance-prepare
```

Record what you observed in the Linux and Android forms. Set `recordedAt` after
the full device check. Keep private Source Configuration, Channel names,
device identifiers, and raw logs out of the evidence.

## 2. Exercise the exact AppImage on Arch/Hyprland

- Make the downloaded AppImage executable if needed. Launch it in the target
  session and verify the Guide opens. In **Settings → App update**, confirm the
  running version matches the candidate and enter it in the Linux form.
- Configure the real Channel Catalog. Browse Channel Groups, scroll repeatedly
  and check for visible stalls, search for Channels and Programmes, and inspect
  the Guide. Restart offline and check Stale Source Snapshot status and manual refresh.
- See and hear H.264/AAC playback. Try pause and live-edge resume, stop and
  restart, fullscreen, volume and mute, and ordinary Channel changes. For
  Agent Control, run `just agent --help`.
- Observe the total provider connection count. Pause, stop, and exit should
  release the connection. Resume should open one at the live edge. Fullscreen
  should preserve it and a Channel change should release it before the next
  opens. On failure, verify recovery ends visibly without overlapping requests.

## 3. Prove key continuity on the physical Realme

Choose the preceding accepted APK, or the signed unpublished predecessor for
a first release. Prepare the phone for a replace install and leave a usable
saved Channel Catalog on the predecessor. If that APK cannot be installed,
resolve the version or device state with app data intact before retrying.

```bash
RELEASE_CANDIDATE="$candidate_dir" RELEASE_PREVIOUS_APK="$previous_apk" \
  RELEASE_PREVIOUS_VERSION="$previous_version" ANDROID_SERIAL="$realme_adb_serial" \
  RELEASE_ACCEPTANCE_OUTPUT="$evidence_dir/android-key-continuity.json" \
  just release-acceptance-prove-continuity
```

## 4. Exercise the accepted APK on that same installation

Copy the device and accepted installation fields from the continuity record
into the Android form. If the device or installation changes, take fresh
observations after proving continuity again.

- Force-stop and relaunch with retained snapshots. The first usable Guide
  must appear within 3 seconds and peak process RSS must stay within 512 MiB.
  Confirm the same Channel Catalog is usable offline after the update and a
  process restart. See [startup measurement](../debug/android-mobile-review.md#catalog-startup).
- Browse, search, and inspect the schedule. Check foreground fetch with missing
  data, Stale Source Snapshot status, manual refresh, and refresh deferral during playback.
- See and hear H.264/AAC playback. Try play, stop, pause and live-edge resume,
  restart, fullscreen, volume and mute, and Channel changes. Select an Audio
  Track, confirm its preference is retained, and observe fallback when unavailable.
- Rotate from portrait Watch into fullscreen and back. Check that the visible
  picture-in-picture window preserves the Playback Session. Exercise background
  and foreground and manual lock and unlock. Check that hiding playback releases
  the request and wake state, and that only previously active playback resumes.
- Interrupt playback and verify that recovery is visible and bounded. Repeat
  Channel changes and check that requests, file descriptors, and handles are released.

## 5. Seal the evidence and approve the exact attempt

Use the artifact ID and digest from the candidate job summary.

```bash
RELEASE_CANDIDATE="$candidate_dir" RELEASE_ACCEPTANCE_EVIDENCE="$evidence_dir" \
  RELEASE_ARTIFACT_ID="$artifact_id" RELEASE_ARTIFACT_DIGEST="$artifact_digest" \
  RELEASE_ACCEPTANCE_OUTPUT="$sealed_dir" just release-acceptance-seal
```

Inspect the sealed verdict and approval comment. To authorize a pending
`release-publish` deployment using the sealed evidence, run:

```bash
RELEASE_CANDIDATE="$candidate_dir" RELEASE_ACCEPTANCE_EVIDENCE="$evidence_dir" \
  RELEASE_ACCEPTANCE_SEALED="$sealed_dir" just release-acceptance-approve
```

## Rejection and reruns

If a device check fails, reject the pending deployment in GitHub. Start a rerun's
review with a freshly downloaded candidate and new observations. Sealing needs
a current, unfinished run. Approval also needs a pending deployment you can review.
