import { reply } from '../fixtures/ipc.mjs';

// Test-only wrapper around a real session. The verifier never sees a fault name.
export function inject(runtime, fault) {
  return { ...runtime, withPage(recipe, fn, options) {
    let waiting = false;
    const respond = (data, cmd, args) => {
      if (fault === 'stalled' && cmd === 'world_pictures') return new Promise(() => {});
      if (fault === 'pending-read' && cmd === 'tags_list' && waiting) return new Promise(() => {});
      if (args?.query?.tags?.join() === 'Quiet') {
        const stale = () => reply(data, cmd, { query: { ...args.query, tags: ['Film'] } });
        if (cmd === 'tags_summary' && fault === 'oldCounts') return new Promise(resolve => setTimeout(() => resolve(stale()), 150));
        if (cmd === 'worlds_search' && fault === 'wrongCards') return stale();
      }
      return reply(data, cmd, args);
    };

    return runtime.withPage(recipe, async session => {
      const { page } = session;

      if (fault === 'hiddenTag') await page.evaluate(() => {
        const other = document.createElement('aside');
        other.setAttribute('aria-label', 'Filters');
        other.innerHTML = '<button class="tag-row"><span class="tag-label">Film</span></button>';
        document.querySelector('.view[hidden]').append(other);
      });
      if (fault === 'noControl') await page.evaluate(() => document.addEventListener('click', event => {
        if (event.ctrlKey && event.target.closest('.tag-row')) {
          event.stopImmediatePropagation();
          event.target.closest('.tag-row').click();
        }
      }, true));
      if (fault === 'hidden-selection') await page.addStyleTag({ content: '.gallery-row .card.selected { visibility: hidden }' });
      if (fault === 'hidden-strip') await page.addStyleTag({ content: '.world-shot[data-picture-path="photos/P043.png"] { opacity: 0 }' });
      if (fault === 'covered-strip') await page.addStyleTag({ content: '.world-shot[data-picture-path="photos/P043.png"] { pointer-events: none }' });
      if (fault === 'disabled-strip' || fault === 'wrong-caption') await page.evaluate(kind => {
        new MutationObserver(() => {
          const selected = document.querySelector('.gallery-row .card.selected .card-name');
          const second = document.querySelector('.drawer .world-shot[data-picture-path="photos/P043.png"]');
          if (kind === 'disabled-strip' && second) second.disabled = true;
          if (kind === 'wrong-caption' && selected?.textContent === 'W042') selected.textContent = 'W099';
        }).observe(document.body, { childList: true, subtree: true });
      }, fault);
      if (fault === 'clipped') await page.addStyleTag({ content: '.picture-close { transform: translateX(200vw) !important }' });
      if (fault === 'hidden') await page.addStyleTag({ content: '.picture-grid [data-picture-path="photos/P042.png"] { visibility:hidden }' });
      if (fault === 'broken') await page.route('**/__fixture/photos/P042.png', route =>
        route.fulfill({ contentType: 'image/png', body: 'not an image' }));
      if (fault === 'ipc') await page.evaluate(async () => {
        await window.__TAURI_INTERNALS__.invoke('PRIVATE_SENTINEL', { secret: 'PRIVATE_SENTINEL' }).catch(() => {});
      });
      if (fault === 'wrong') await page.evaluate(() => {
        document.addEventListener('click', event => {
          if (event.target.closest('.drawer [data-picture-path="photos/P042.png"]')) {
            event.stopImmediatePropagation();
            document.querySelector('.drawer [data-picture-path="photos/P043.png"]').click();
          }
        }, true);
      });
      if (fault === 'ambiguous') await page.evaluate(() => {
        document.addEventListener('wheel', () => {
          const clone = document.createElement('div');
          clone.dataset.worldId = 'wrld_00000000-0000-4000-8000-000000000042';
          clone.innerHTML = '<button class="card-open">duplicate</button>';
          document.querySelector('.view:not([hidden])').append(clone);
        }, { once: true });
      });
      if (fault === 'stale' || fault === 'extra') await page.evaluate(kind => {
        let opened = false;
        const alter = () => {
          const grid = document.querySelector('.view:not([hidden]) .picture-grid');
          const viewer = !!document.querySelector('.view:not([hidden]) .picture-stage');
          opened ||= viewer;
          // The grid can mount before the viewer. Only inject the Close fault after it leaves.
          if (!grid || !opened || viewer !== (kind === 'stale')) return;
          if (grid.querySelector('[data-picture-path="photos/P099.png"]')) return;
          const placeholder = document.createElement('button');
          placeholder.dataset.picturePath = 'photos/P099.png';
          placeholder.textContent = 'Extra';
          grid.append(placeholder);
        };
        new MutationObserver(alter).observe(document.body, { childList: true, subtree: true });
      }, fault);
      if (['jump', 'drift', 'invisible', 'late-correction', 'pending-read'].includes(fault)) await page.evaluate(kind => {
        document.addEventListener('keydown', event => {
          if (event.altKey && event.key === 'ArrowLeft') {
            const corrupt = () => {
              const list = document.querySelector('.view:not([hidden]) .gallery-virtual')?.parentElement;
              if (!list) return requestAnimationFrame(corrupt);
              if (kind === 'invisible') list.style.visibility = 'hidden';
              else if (kind === 'jump') list.scrollTop = 0;
              else {
                const grid = list.querySelector('.gallery-virtual');
                grid.style.transform = 'translateY(8px)';
                if (kind === 'late-correction') setTimeout(() => grid.style.removeProperty('transform'), 1100);
                if (kind === 'pending-read') void window.pauseTags().then(() => window.__TAURI_INTERNALS__.invoke('tags_list'));
              }
            };
            requestAnimationFrame(corrupt);
          }
        }, true);
      }, fault);
      if (fault === 'pending-read') await page.exposeFunction('pauseTags', () => { waiting = true; });
      return fn(session);
    }, { ...options, respond: options?.respond ?? respond });
  } };
}
