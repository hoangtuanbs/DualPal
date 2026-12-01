<script lang="ts">
  import { untrack } from "svelte";
  import { api, errorMessage, type Entry, type Location, type Operation } from "./api";
  import { formatBytes, formatDate } from "./format";
  import {
    BITS,
    WHO,
    changeOps,
    fromLocalInput,
    octal,
    parseId,
    parseOctal,
    symbolic,
    toLocalInput,
    type OwnerIds,
  } from "./properties";

  let {
    entry,
    fs,
    readOnly = false,
    onapply,
    oncancel,
  }: {
    entry: Entry;
    /** File system id of the pane the entry comes from. */
    fs: string;
    /** Viewing only, e.g. inside an archive. */
    readOnly?: boolean;
    onapply: (ops: Operation[]) => void;
    oncancel: () => void;
  } = $props();

  const loc: Location = $derived({ fs, path: entry.path });

  // ---- what the item is now (read on open, and compared on Apply) ----------
  let owner = $state<OwnerIds | null>(null);
  let ownerState = $state<"loading" | "none" | "ready" | "error">("loading");
  let ownerError = $state("");
  // SFTP's owner change follows a link to its target, while the owner shown
  // is the link's own, so a link's owner is only shown there, not changed.
  const ownerEditable = $derived(!(entry.symlink && fs !== "local"));
  $effect(() => {
    const l = loc;
    api.ownership(l).then(
      (o) => {
        if (l.path !== entry.path) return;
        owner = o;
        ownerState = o ? "ready" : "none";
      },
      (e) => {
        ownerState = "error";
        ownerError = errorMessage(e);
      },
    );
  });

  // ---- what the user has typed ---------------------------------------------
  // Permission bits only; the file type bits stay as they were. The dialog is
  // opened for one item at a time, so these start from that item's values.
  const start = untrack(() => entry);
  let bits = $state(start.mode != null ? start.mode & 0o7777 : 0);
  let octalText = $state(start.mode != null ? octal(start.mode) : "");
  let modifiedText = $state(toLocalInput(start.modifiedMs));
  let uidText = $state("");
  let gidText = $state("");
  let error = $state("");
  let firstField: HTMLInputElement | undefined = $state();

  // Start on the first field, so Escape and the keyboard work straight away.
  $effect(() => {
    firstField?.focus();
  });

  // Fill in the owner fields once it has loaded, without overwriting edits.
  $effect(() => {
    const o = owner;
    if (o && uidText === "" && gidText === "") {
      uidText = String(o.uid);
      gidText = String(o.gid);
    }
  });

  function toggle(bit: number) {
    if (readOnly) return;
    bits ^= bit;
    octalText = octal(bits);
  }

  function typedOctal() {
    const m = parseOctal(octalText);
    if (m === null) {
      octalText = octal(bits);
      return;
    }
    bits = m & 0o7777;
    octalText = octal(bits);
  }

  function apply(e: SubmitEvent) {
    e.preventDefault();
    error = "";
    if (readOnly) return;
    let after: OwnerIds | null = null;
    if (ownerState === "ready") {
      const uid = parseId(uidText);
      const gid = parseId(gidText);
      if (uid === null || gid === null) {
        error = "Owner and group must be whole numbers.";
        return;
      }
      after = { uid, gid };
    }
    const modifiedMs = modifiedText === "" ? null : fromLocalInput(modifiedText);
    if (modifiedText !== "" && modifiedMs === null) {
      error = "The modified date is not a valid date and time.";
      return;
    }
    const ops = changeOps(
      loc,
      { mode: entry.mode, modifiedMs: entry.modifiedMs, owner },
      {
        mode: entry.mode == null ? null : (entry.mode & ~0o7777) | bits,
        modifiedMs,
        owner: after,
      },
    );
    onapply(ops);
  }

  function keydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.stopPropagation();
      oncancel();
    }
  }

  const kind = $derived(
    entry.kind === "dir" ? "Folder" : entry.kind === "file" ? "File" : "Other",
  );
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="backdrop" onkeydown={keydown}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label="Properties of {entry.name}" data-testid="properties-dialog">
    <form onsubmit={apply}>
      <h2>{entry.name}</h2>

      <dl class="facts">
        <dt>Kind</dt>
        <dd>{kind}{entry.symlink ? " (symbolic link)" : ""}</dd>
        <dt>Location</dt>
        <dd class="path">{entry.path}</dd>
        {#if entry.kind !== "dir"}
          <dt>Size</dt>
          <dd>{formatBytes(entry.size)}</dd>
        {/if}
        {#if entry.createdMs != null}
          <dt>Created</dt>
          <dd>{formatDate(entry.createdMs)}</dd>
        {/if}
      </dl>

      <fieldset disabled={readOnly}>
        <legend>Modified</legend>
        <input
          bind:this={firstField}
          type="datetime-local"
          step="1"
          bind:value={modifiedText}
          aria-label="Modified date and time"
          data-testid="properties-modified"
        />
      </fieldset>

      {#if entry.mode != null}
        <fieldset disabled={readOnly} class="perms-field">
          <legend>Permissions</legend>
          <table class="perms">
            <thead>
              <tr><th></th>{#each BITS as [label]}<th>{label}</th>{/each}</tr>
            </thead>
            <tbody>
              {#each WHO as [who, shift]}
                <tr>
                  <th scope="row">{who}</th>
                  {#each BITS as [label, bit]}
                    <td>
                      <input
                        type="checkbox"
                        checked={(bits & (bit << shift)) !== 0}
                        onchange={() => toggle(bit << shift)}
                        aria-label="{who} {label}"
                      />
                    </td>
                  {/each}
                </tr>
              {/each}
            </tbody>
          </table>
          <div class="octal">
            <span>{symbolic(bits)}</span>
            <input
              bind:value={octalText}
              onblur={typedOctal}
              onkeydown={(e) => e.key === "Enter" && (e.preventDefault(), typedOctal())}
              maxlength="4"
              aria-label="Octal permissions"
              data-testid="properties-octal"
            />
          </div>
        </fieldset>
      {/if}

      <fieldset disabled={readOnly || ownerState !== "ready" || !ownerEditable} class="owner-field">
        <legend>Owner</legend>
        {#if ownerState === "loading"}
          <p class="note">Reading the owner…</p>
        {:else if ownerState === "none"}
          <p class="note">Owners are not available on this location.</p>
        {:else if ownerState === "error"}
          <p class="note">The owner could not be read{ownerError ? `: ${ownerError}` : "."}</p>
        {:else}
          {#if !ownerEditable}<p class="note">A link's owner can't be changed on this server.</p>{/if}
          <label>User ID <input bind:value={uidText} inputmode="numeric" aria-label="User ID" data-testid="properties-uid" /></label>
          <label>Group ID <input bind:value={gidText} inputmode="numeric" aria-label="Group ID" data-testid="properties-gid" /></label>
        {/if}
      </fieldset>

      {#if readOnly}
        <p class="note">Read-only here. Items inside archives can't be changed.</p>
      {/if}
      {#if error}<p class="error" role="alert">{error}</p>{/if}

      <div class="buttons">
        <button type="button" class="secondary" onclick={oncancel} data-testid="properties-cancel">
          {readOnly ? "Close" : "Cancel"}
        </button>
        {#if !readOnly}
          <button type="submit" class="primary" data-testid="properties-apply">Apply</button>
        {/if}
      </div>
    </form>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgb(0 0 0 / 0.35);
    display: grid;
    place-items: center;
    z-index: 10;
  }
  .dialog {
    width: min(460px, calc(100vw - 32px));
    max-height: calc(100vh - 32px);
    overflow-y: auto;
    padding: 18px;
    border-radius: 12px;
    background: var(--pane-bg);
    border: 1px solid var(--border);
    box-shadow: 0 20px 50px rgb(0 0 0 / 0.35);
    box-sizing: border-box;
  }
  h2 {
    margin: 0 0 10px;
    font-size: 15px;
    overflow-wrap: anywhere;
  }
  .facts {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 4px 12px;
    margin: 0 0 10px;
    font-size: 13px;
  }
  .facts dt {
    color: var(--muted);
  }
  .facts dd {
    margin: 0;
    min-width: 0;
  }
  .path {
    overflow-wrap: anywhere;
  }
  fieldset {
    border: 1px solid var(--border);
    border-radius: 8px;
    margin: 0 0 10px;
    padding: 6px 10px 10px;
    min-width: 0;
  }
  legend {
    padding: 0 4px;
    font-size: 12px;
    color: var(--muted);
  }
  input {
    box-sizing: border-box;
    padding: 4px 6px;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--control);
    color: var(--text);
    font: inherit;
  }
  label {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: 13px;
    margin: 4px 0;
  }
  label input {
    width: 7em;
  }
  .perms {
    border-collapse: collapse;
    font-size: 13px;
  }
  .perms th,
  .perms td {
    padding: 2px 10px;
    text-align: center;
    font-weight: normal;
  }
  .perms th[scope="row"] {
    text-align: left;
  }
  .octal {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-top: 6px;
    font-size: 13px;
  }
  .octal span {
    font-family: ui-monospace, monospace;
  }
  .octal input {
    width: 4.5em;
  }
  .note {
    margin: 2px 0;
    color: var(--muted);
    font-size: 13px;
  }
  .error {
    color: var(--danger, #c0392b);
    font-size: 13px;
    margin: 4px 0 8px;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 12px;
  }
  button {
    padding: 6px 14px;
    border-radius: 6px;
    font: inherit;
    cursor: pointer;
    border: 1px solid var(--border);
    background: var(--control);
    color: var(--text);
  }
  button.primary {
    background: var(--accent);
    color: var(--on-accent, #fff);
    border-color: transparent;
  }
</style>
