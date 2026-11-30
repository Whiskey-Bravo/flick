import { useEffect, useState } from "preact/hooks";
import { openReport, reportDetails } from "./api";
import "./report.css";
import { fullText, issueFields, issueUrl, type Details, type Draft, type Kind } from "./reportText";

const NOTE = "This will be public on GitHub. Read the preview first. The full report is also copied, in case GitHub asks you to sign in.";

/** Report a problem or suggest an idea: the friend's words, a preview of
 * everything that goes out (any event or search line can be removed), and
 * "Open on GitHub". Nothing leaves the PC before that button. */
export function Report() {
  const [details, setDetails] = useState<Details | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft>({
    kind: "problem",
    happened: "",
    expected: "",
    idea: "",
    includeSearches: false,
    removedEvents: new Set(),
    removedSearches: new Set(),
  });
  const [sent, setSent] = useState<{ ok: true } | { ok: false; reason: string } | null>(null);

  useEffect(() => {
    reportDetails().then(setDetails, (e) => setLoadError(String(e)));
  }, []);

  const patch = (p: Partial<Draft>) => {
    setDraft((d) => ({ ...d, ...p }));
    setSent(null);
  };
  const remove = (which: "removedEvents" | "removedSearches", i: number) =>
    patch({ [which]: new Set([...draft[which], i]) } as Partial<Draft>);

  const words = draft.kind === "idea" ? draft.idea : draft.happened;
  const ready = details !== null && words.trim() !== "";

  const send = () => {
    if (!details) return;
    openReport(issueUrl(draft, details), fullText(draft, details)).then(
      () => setSent({ ok: true }),
      (e) => setSent({ ok: false, reason: String(e) }),
    );
  };

  const kindButton = (kind: Kind, label: string) => (
    <button class={draft.kind === kind ? "rp-kind active" : "rp-kind"} aria-pressed={draft.kind === kind} onClick={() => patch({ kind })}>
      {label}
    </button>
  );

  const fields = details ? issueFields(draft, details) : null;

  return (
    <div class="rp">
      <div class="row rp-kinds">
        {kindButton("problem", "Report a problem")}
        {kindButton("idea", "Suggest an idea")}
      </div>

      {details?.crashed && draft.kind === "problem" && (
        <p class="hint">Flick closed unexpectedly; the crash is included below.</p>
      )}

      {draft.kind === "problem" ? (
        <>
          <label class="sc-field">
            <span>What happened?</span>
            <textarea rows={4} value={draft.happened} onInput={(e) => patch({ happened: e.currentTarget.value })} />
          </label>
          <label class="sc-field">
            <span>What did you expect?</span>
            <textarea rows={3} value={draft.expected} onInput={(e) => patch({ expected: e.currentTarget.value })} />
          </label>
          <label class="check">
            <input
              type="checkbox"
              checked={draft.includeSearches}
              onChange={(e) => patch({ includeSearches: e.currentTarget.checked })}
            />
            Include my last 20 searches
          </label>
        </>
      ) : (
        <label class="sc-field">
          <span>Your idea</span>
          <textarea rows={6} value={draft.idea} onInput={(e) => patch({ idea: e.currentTarget.value })} />
        </label>
      )}

      {loadError !== null && <p class="error">Could not read Flick's details: {loadError}</p>}

      {fields && (
        <div class="rp-preview" aria-label="Preview">
          <h2>Preview</h2>
          {draft.kind === "problem" ? (
            <>
              <div class="rp-block">
                <div class="rp-head">Details</div>
                <pre>{fields.details}</pre>
              </div>
              <div class="rp-block">
                <div class="rp-head">Recent events {details!.events.length === 0 && <span class="hint">(none yet)</span>}</div>
                <ul class="rp-lines">
                  {details!.events.map((line, i) =>
                    draft.removedEvents.has(i) ? null : (
                      <li key={i}>
                        <code>{line}</code>
                        <button class="rp-remove" title="Leave this line out" onClick={() => remove("removedEvents", i)}>
                          ×
                        </button>
                      </li>
                    ),
                  )}
                </ul>
              </div>
              {draft.includeSearches && (
                <div class="rp-block">
                  <div class="rp-head">Last searches {details!.searches.length === 0 && <span class="hint">(none yet)</span>}</div>
                  <ul class="rp-lines">
                    {details!.searches.map((line, i) =>
                      draft.removedSearches.has(i) ? null : (
                        <li key={i}>
                          <code>{line}</code>
                          <button class="rp-remove" title="Leave this search out" onClick={() => remove("removedSearches", i)}>
                            ×
                          </button>
                        </li>
                      ),
                    )}
                  </ul>
                </div>
              )}
            </>
          ) : (
            <div class="rp-block">
              <pre>{`Flick ${fields.version}`}</pre>
            </div>
          )}
        </div>
      )}

      <div class="row">
        <button disabled={!ready} onClick={send}>
          Open on GitHub
        </button>
        {sent?.ok && <span class="ok">Opened in your browser. The report is on your clipboard too.</span>}
      </div>
      {sent && !sent.ok && <p class="error">Could not open GitHub: {sent.reason}</p>}
      <p class="hint">{NOTE}</p>
    </div>
  );
}
