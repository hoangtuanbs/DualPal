<script lang="ts">
  import { defaultLinkName } from "./properties";

  let {
    folder,
    target = "",
    onconfirm,
    oncancel,
  }: {
    /** Folder the new link goes in, shown for context. */
    folder: string;
    /** What the link points at; typed as given, may be relative to `folder`. */
    target?: string;
    /** Called with the link's name and its target. */
    onconfirm: (name: string, target: string) => void;
    oncancel: () => void;
  } = $props();

  // svelte-ignore state_referenced_locally
  let name = $state(defaultLinkName(target.split(/[\\/]/).filter(Boolean).pop() ?? "item"));
  // svelte-ignore state_referenced_locally
  let to = $state(target);
  let error = $state("");
  let nameField: HTMLInputElement | undefined = $state();

  // Start on the name, selected, so the link can be named straight away.
  $effect(() => {
    nameField?.focus();
    nameField?.select();
  });

  function submit(e: SubmitEvent) {
    e.preventDefault();
    const n = name.trim();
    const t = to.trim();
    if (!n) return (error = "Give the link a name.");
    if (/[\\/]/.test(n)) return (error = "A link's name can't contain a slash.");
    if (!t) return (error = "Say what the link should point at.");
    onconfirm(n, t);
  }

  function keydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.stopPropagation();
      oncancel();
    }
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="backdrop" onkeydown={keydown}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label="New symbolic link" data-testid="link-dialog">
    <form onsubmit={submit}>
      <h2>New symbolic link</h2>
      <p class="folder">In {folder}</p>
      <label>
        Name
        <input bind:this={nameField} bind:value={name} spellcheck="false" autocomplete="off" aria-label="Link name" data-testid="link-name" />
      </label>
      <label>
        Points to
        <input bind:value={to} spellcheck="false" autocomplete="off" aria-label="Link target" data-testid="link-target" />
      </label>
      <p class="hint">A relative path is taken from the folder the link is in.</p>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      <div class="buttons">
        <button type="button" class="secondary" onclick={oncancel} data-testid="link-cancel">Cancel</button>
        <button type="submit" class="primary" data-testid="link-ok">Create Link</button>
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
    width: min(440px, calc(100vw - 32px));
    padding: 18px;
    border-radius: 12px;
    background: var(--pane-bg);
    border: 1px solid var(--border);
    box-shadow: 0 20px 50px rgb(0 0 0 / 0.35);
    box-sizing: border-box;
  }
  h2 {
    margin: 0 0 6px;
    font-size: 15px;
  }
  .folder,
  .hint {
    margin: 0 0 10px;
    color: var(--muted);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  label {
    display: block;
    font-size: 13px;
    margin-bottom: 10px;
  }
  input {
    display: block;
    width: 100%;
    box-sizing: border-box;
    margin-top: 4px;
    padding: 6px 8px;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--control);
    color: var(--text);
    font: inherit;
  }
  .error {
    color: var(--danger, #c0392b);
    font-size: 13px;
    margin: 0 0 8px;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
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
