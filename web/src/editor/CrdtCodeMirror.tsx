import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useRef,
} from "react";
import { defaultKeymap } from "@codemirror/commands";
import { markdown } from "@codemirror/lang-markdown";
import {
  Annotation,
  EditorState,
  Prec,
  RangeSetBuilder,
  StateEffect,
  StateField,
} from "@codemirror/state";
import {
  Decoration,
  type DecorationSet,
  EditorView,
  keymap,
  lineNumbers,
  WidgetType,
} from "@codemirror/view";
import type { EditorPatchUtf16, ResolvedPeerCursor } from "../engine/crdt-client";

const RemoteSyncAnnotation = Annotation.define<boolean>();
const SetRemoteCursorsEffect = StateEffect.define<ResolvedPeerCursor[]>();

class RemoteCaretWidget extends WidgetType {
  private readonly name: string;
  private readonly color: string;

  constructor(name: string, color: string) {
    super();
    this.name = name;
    this.color = color;
  }

  override eq(other: RemoteCaretWidget): boolean {
    return this.name === other.name && this.color === other.color;
  }

  override toDOM(): HTMLElement {
    const wrap = document.createElement("span");
    wrap.className = "relative inline-block w-[2px] h-[1.15em] align-text-bottom pointer-events-none select-none";
    wrap.setAttribute("data-testid", "remote-cursor");
    wrap.style.backgroundColor = this.color;

    const pill = document.createElement("span");
    pill.textContent = this.name;
    pill.setAttribute("data-testid", "remote-cursor-label");
    pill.className =
      "absolute left-0 -top-4 px-1 py-0 text-[10px] leading-tight font-mono font-semibold text-zinc-950 rounded-sm whitespace-nowrap shadow z-10";
    pill.style.backgroundColor = this.color;

    wrap.appendChild(pill);
    return wrap;
  }
}

function buildCursorDecorations(
  docLen: number,
  cursors: ResolvedPeerCursor[]
): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  const items: Array<{ from: number; to: number; deco: Decoration }> = [];

  for (const c of cursors) {
    if (c.cursor_utf16 === null) {
      continue;
    }
    const pos = Math.max(0, Math.min(c.cursor_utf16, docLen));
    if (c.selection_end_utf16 !== null && c.selection_end_utf16 !== c.cursor_utf16) {
      const end = Math.max(0, Math.min(c.selection_end_utf16, docLen));
      const selFrom = Math.min(pos, end);
      const selTo = Math.max(pos, end);
      if (selFrom < selTo) {
        items.push({
          from: selFrom,
          to: selTo,
          deco: Decoration.mark({
            attributes: {
              style: `background-color: color-mix(in srgb, ${c.color_hsl} 24%, transparent);`,
            },
          }),
        });
      }
    }
    items.push({
      from: pos,
      to: pos,
      deco: Decoration.widget({
        widget: new RemoteCaretWidget(c.display_name, c.color_hsl),
        side: 1,
      }),
    });
  }

  items.sort((a, b) => (a.from !== b.from ? a.from - b.from : a.to - b.to));
  for (const it of items) {
    builder.add(it.from, it.to, it.deco);
  }
  return builder.finish();
}

const remoteCursorsField = StateField.define<DecorationSet>({
  create() {
    return Decoration.none;
  },
  update(decos, tr) {
    for (const eff of tr.effects) {
      if (eff.is(SetRemoteCursorsEffect)) {
        return buildCursorDecorations(tr.state.doc.length, eff.value);
      }
    }
    if (tr.docChanged) {
      return decos.map(tr.changes);
    }
    return decos;
  },
  provide: (f) => EditorView.decorations.from(f),
});

const editorTheme = EditorView.theme(
  {
    "&": {
      backgroundColor: "#09090b",
      color: "#e4e4e7",
      fontSize: "13px",
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
      height: "100%",
    },
    ".cm-scroller": {
      overflow: "auto",
      lineHeight: "1.6",
    },
    ".cm-content": {
      padding: "12px 10px",
      caretColor: "#34d399",
      minHeight: "220px",
    },
    ".cm-gutters": {
      backgroundColor: "#0c0c0f",
      color: "#52525b",
      borderRight: "1px solid #27272a",
    },
    ".cm-activeLine": {
      backgroundColor: "rgba(39, 39, 42, 0.35)",
    },
    "&.cm-focused": {
      outline: "none",
    },
  },
  { dark: true }
);

export interface CrdtEditorHandle {
  applyPatches: (patches: EditorPatchUtf16[]) => void;
  resetDoc: (fullText: string) => void;
  setRemoteCursors: (cursors: ResolvedPeerCursor[]) => void;
  getText: () => string;
  focus: () => void;
}

interface CrdtCodeMirrorProps {
  initialText?: string;
  testId: string;
  accentColor?: string;
  onLocalInsert: (utf16Pos: number, text: string) => void;
  onLocalDelete: (utf16Pos: number, utf16Len: number) => void;
  onCursorChange?: (headUtf16: number, anchorUtf16: number) => void;
  onUndo: () => void;
  onRedo: () => void;
}

export const CrdtCodeMirror = forwardRef<CrdtEditorHandle, CrdtCodeMirrorProps>(
  function CrdtCodeMirror(
    {
      initialText = "",
      testId,
      accentColor = "#34d399",
      onLocalInsert,
      onLocalDelete,
      onCursorChange,
      onUndo,
      onRedo,
    },
    ref
  ) {
    const hostRef = useRef<HTMLDivElement | null>(null);
    const viewRef = useRef<EditorView | null>(null);

    const callbacksRef = useRef({
      onLocalInsert,
      onLocalDelete,
      onCursorChange,
      onUndo,
      onRedo,
    });
    callbacksRef.current = {
      onLocalInsert,
      onLocalDelete,
      onCursorChange,
      onUndo,
      onRedo,
    };

    useEffect(() => {
      if (!hostRef.current) {
        return;
      }
      const state = EditorState.create({
        doc: initialText,
        extensions: [
          lineNumbers(),
          markdown(),
          editorTheme,
          EditorView.lineWrapping,
          remoteCursorsField,
          EditorView.contentAttributes.of({
            "data-testid": testId,
            "aria-label": testId,
            style: `caret-color: ${accentColor};`,
          }),
          Prec.highest(
            keymap.of([
              {
                key: "Mod-z",
                run: () => {
                  callbacksRef.current.onUndo();
                  return true;
                },
              },
              {
                key: "Mod-Shift-z",
                run: () => {
                  callbacksRef.current.onRedo();
                  return true;
                },
              },
              {
                key: "Mod-y",
                run: () => {
                  callbacksRef.current.onRedo();
                  return true;
                },
              },
            ])
          ),
          keymap.of(defaultKeymap),
          EditorView.updateListener.of((update) => {
            const isRemote = update.transactions.some((tr) =>
              tr.annotation(RemoteSyncAnnotation)
            );
            if (!isRemote && update.docChanged) {
              let offsetDelta = 0;
              update.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
                const pos = fromA + offsetDelta;
                const delLen = toA - fromA;
                if (delLen > 0) {
                  callbacksRef.current.onLocalDelete(pos, delLen);
                  offsetDelta -= delLen;
                }
                const insText = inserted.toString();
                if (insText.length > 0) {
                  callbacksRef.current.onLocalInsert(pos, insText);
                  offsetDelta += insText.length;
                }
              });
            }
            if (update.docChanged && hostRef.current) {
              hostRef.current.dataset.docText = update.state.doc.toString();
            }
            if (update.selectionSet || update.docChanged) {
              const sel = update.state.selection.main;
              callbacksRef.current.onCursorChange?.(sel.head, sel.anchor);
            }
          }),
        ],
      });

      const view = new EditorView({
        state,
        parent: hostRef.current,
      });
      hostRef.current.dataset.docText = view.state.doc.toString();
      viewRef.current = view;

      return () => {
        view.destroy();
        viewRef.current = null;
      };
      // Initialize EditorView once per mount; document updates flow through ref handle.
      // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [testId]);

    useImperativeHandle(
      ref,
      () => ({
        applyPatches(patches: EditorPatchUtf16[]) {
          const view = viewRef.current;
          if (!view || patches.length === 0) {
            return;
          }
          // Apply patches sequentially so each UTF-16 offset reflects prior patches in the batch.
          for (const p of patches) {
            const docLen = view.state.doc.length;
            const from = Math.max(0, Math.min(p.from, docLen));
            const to = Math.max(from, Math.min(p.to, docLen));
            view.dispatch({
              changes: { from, to, insert: p.insert },
              annotations: RemoteSyncAnnotation.of(true),
            });
          }
        },
        resetDoc(fullText: string) {
          const view = viewRef.current;
          if (!view) {
            return;
          }
          const current = view.state.doc.toString();
          if (current === fullText) {
            return;
          }
          view.dispatch({
            changes: { from: 0, to: current.length, insert: fullText },
            annotations: RemoteSyncAnnotation.of(true),
          });
        },
        setRemoteCursors(cursors: ResolvedPeerCursor[]) {
          const view = viewRef.current;
          if (!view) {
            return;
          }
          view.dispatch({
            effects: SetRemoteCursorsEffect.of(cursors),
          });
        },
        getText() {
          return viewRef.current?.state.doc.toString() ?? "";
        },
        focus() {
          viewRef.current?.focus();
        },
      }),
      []
    );

    return (
      <div
        ref={hostRef}
        data-testid={`${testId}-wrapper`}
        className="h-full w-full overflow-hidden bg-zinc-950"
      />
    );
  }
);
