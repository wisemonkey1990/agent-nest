<script lang="ts">
  import type { ApprovalDecision, ApprovalRequest } from "./api";

  let { request, onDecide }: { request: ApprovalRequest; onDecide: (d: ApprovalDecision) => void } = $props();

  const args = $derived(JSON.stringify(request.arguments ?? {}, null, 2));
</script>

<div class="backdrop">
  <div class="dialog" role="dialog" aria-modal="true">
    <h3>允许运行这个工具吗？</h3>
    <p><b>{request.tool}</b> <span class="muted">来自 {request.server}</span></p>
    {#if request.description}<p class="muted desc">{request.description}</p>{/if}
    <pre>{args}</pre>
    <div class="row">
      <button class="danger" onclick={() => onDecide("deny")}>拒绝</button>
      <span class="spacer"></span>
      <button onclick={() => onDecide("allow_always")}>总是允许</button>
      <button class="primary" onclick={() => onDecide("allow")}>允许一次</button>
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.35); display: grid; place-items: center; z-index: 20; }
  .dialog { width: min(560px, 92vw); background: var(--panel); border: 1px solid var(--border); border-radius: var(--radius); padding: 18px 20px; }
  h3 { margin: 0 0 8px; }
  .desc { max-height: 80px; overflow: auto; }
  pre { background: var(--code-bg); padding: 10px; border-radius: 8px; max-height: 260px; overflow: auto; font-size: 12px; }
</style>
