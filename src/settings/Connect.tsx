import { useId, useState } from 'react'
import { ChevronDown, ShieldCheck } from '@/ui/pixel-icons'
import { Tag } from '@/ui'
import { cn } from '@/lib/utils'

/*
 * "How Kryoto connects" (kryoto-node docs/CONNECTING.md), in the same words as
 * Kryoto Desktop and Kryoto Mobile: Automatic (Kryoto Nodes first, then
 * Kryoto's servers) or Only Kryoto's servers. Asked once as the first step of
 * the first start (boot/Welcome.tsx) and kept in Settings > About. In the
 * launcher the nodes bring only its own updates when GitHub does not answer
 * (src-tauri/src/update_nodes.rs); Only Kryoto's servers turns that off.
 * The launcher has no translations yet, so the words are here.
 */

export type Connect = 'auto' | 'kryoto'

export const CONNECT_TITLE = 'How Kryoto connects'
export const CONNECT_INTRO = 'Your account always stays with kryo.to. Kryoto Nodes, PCs that help carry Kryoto, bring only public things: the catalog, covers, game files and app updates.'
export const CONNECT_LATER = 'You can change this any time in Settings.'

const CHOICES: { value: Connect; title: string; says: string }[] = [
  {
    value: 'auto',
    title: 'Automatic',
    says: 'Fastest, and keeps working when kryo.to is down. Files from nodes are encrypted and checked piece by piece, so nobody can change them. Node keepers see your IP address, like any download.',
  },
  {
    value: 'kryoto',
    title: "Only Kryoto's servers",
    says: "Nobody but Kryoto sees your IP address. Slower when Kryoto's storage is busy, and nothing works while kryo.to is down.",
  },
]

/** The two choices, Automatic first and recommended. */
export function ConnectChoice({ value, onChange }: { value: Connect; onChange: (next: Connect) => void }) {
  return (
    <div role="radiogroup" aria-label={CONNECT_TITLE} className="grid gap-2 text-left">
      {CHOICES.map((c, i) => {
        const on = value === c.value
        return (
          <button
            key={c.value}
            type="button"
            role="radio"
            aria-checked={on}
            tabIndex={on ? 0 : -1}
            onClick={() => onChange(c.value)}
            onKeyDown={(e) => {
              if (!['ArrowDown', 'ArrowUp', 'ArrowLeft', 'ArrowRight'].includes(e.key)) return
              e.preventDefault()
              const next = CHOICES[(i + 1) % CHOICES.length]
              if (!next) return
              onChange(next.value)
              e.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]').item(CHOICES.indexOf(next))?.focus()
            }}
            className={cn('kryo-radius grid gap-1.5 border bg-card px-4 py-3 text-left transition-colors', on ? 'border-primary' : 'border-border hover:border-muted-foreground/60')}
          >
            <span className="flex items-center gap-2.5">
              <span aria-hidden className={cn('kryo-pill grid size-4 shrink-0 place-items-center border', on ? 'border-primary' : 'border-muted-foreground/60')}>
                {on ? <span className="kryo-pill size-2 bg-primary" /> : null}
              </span>
              <span className="text-[13px] font-bold text-foreground">{c.title}</span>
              {c.value === 'auto' ? <Tag tone="primary">Recommended</Tag> : null}
            </span>
            <span className="text-xs leading-relaxed text-muted-foreground">{c.says}</span>
          </button>
        )
      })}
    </div>
  )
}

const SAFE = [
  'Every game file is encrypted and split into pieces.',
  'kryo.to signs the list of pieces, and the app checks every piece against it.',
  "A node can't read a game it has no access to, can't change a single byte without the app noticing, and can't add anything.",
  'A bad piece is thrown away and fetched elsewhere. The worst a node can do is be slow.',
]

/** "How is it safe?": four plain lines, opened in place. */
export function SafeExplainer() {
  const [open, setOpen] = useState(false)
  const id = useId()
  return (
    <div className="grid gap-2 text-left">
      <button
        type="button"
        aria-expanded={open}
        aria-controls={id}
        onClick={() => setOpen((o) => !o)}
        className="kryo-square flex w-fit items-center gap-1.5 text-xs font-bold text-primary underline underline-offset-2"
      >
        How is it safe?
        <ChevronDown aria-hidden className={cn('size-3 transition-transform', open && 'rotate-180')} />
      </button>
      {open ? (
        <ul id={id} className="kryo-in grid gap-1.5">
          {SAFE.map((line) => (
            <li key={line} className="flex items-start gap-2 text-xs leading-relaxed text-muted-foreground">
              <ShieldCheck aria-hidden className="mt-0.5 size-3.5 shrink-0 text-primary" />
              <span>{line}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  )
}
