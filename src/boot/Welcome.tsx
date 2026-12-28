import { useState } from 'react'
import { ArrowRight, Layers, Plus, RotateCw } from '@/ui/pixel-icons'
import { Button, Caption, inputCls } from '@/ui'
import { LogoMotion, SCENES } from '@/ui/logo/LogoMotion'
import { BlockIcon } from '@/ui/BlockIcon'
import type { VersionList } from '@/lib/api'
import { useApp } from '@/lib/app-context'
import { activeProfile, useProfiles } from '@/lib/store'
import { cn } from '@/lib/utils'
import { OwnedNameNote, useNewProfile } from '@/profiles/Profiles'
import { CONNECT_INTRO, CONNECT_LATER, CONNECT_TITLE, ConnectChoice, SafeExplainer, type Connect } from '@/settings/Connect'

/**
 * The first start: how Kryoto connects (settings/Connect.tsx), a name to play
 * under, then something to play. Each skippable, and never shown again once
 * done; Skip on the first keeps Automatic.
 */
export function Welcome({
  versions,
  versionsError,
  onRetry,
  onInstall,
  onBrowse,
  onSkip,
}: {
  versions: VersionList | null
  versionsError: string | null
  onRetry: () => void
  onInstall: (version: string) => void
  onBrowse: () => void
  onSkip: () => void
}) {
  const profiles = useProfiles()
  const profile = activeProfile(profiles)
  // The step after the name shows by itself once there is a profile.
  const { name, setName, error, warned, ready, add } = useNewProfile(() => {})
  const { settings, saveSettings } = useApp()
  const [connect, setConnect] = useState<Connect>('auto')

  return (
    <div className="grid h-full place-items-center overflow-y-auto p-8">
      <div className="kryo-in grid w-full max-w-lg justify-items-center gap-8 text-center">
        <div className="grid justify-items-center gap-5">
          <div className="flex items-center gap-4">
            <BlockIcon name="grass" className="size-14" build glint />
            {/* The word's own box, which the icon it unfolds from stands a little out of. */}
            <LogoMotion scene={SCENES.unfold} stage={{ W: 150, H: 50, S: 2, s: 2 }} view={[31, 14, 88, 22]} unit={2} title="kryo.to" />
          </div>
          <div className="grid gap-2">
            <h1 className="text-2xl font-bold">Minecraft, every version</h1>
            <p className="text-xs leading-relaxed text-muted-foreground">From today's release back to the first alpha, with Fabric, Forge and mods a click away. Java and the game files download by themselves.</p>
          </div>
        </div>

        {!settings.connectChosen ? (
          <div className="grid w-full gap-3">
            <Caption>1 · {CONNECT_TITLE}</Caption>
            <p className="text-xs leading-relaxed text-muted-foreground">{CONNECT_INTRO}</p>
            <ConnectChoice value={connect} onChange={setConnect} />
            <SafeExplainer />
            <p className="text-[13px] leading-relaxed text-muted-foreground">{CONNECT_LATER}</p>
            <Button variant="primary" size="lg" onClick={() => void saveSettings({ connect, connectChosen: true })}>
              Continue <ArrowRight className="size-4" />
            </Button>
          </div>
        ) : !profile ? (
          <div className="grid w-full gap-3">
            <Caption>2 · Your name in game</Caption>
            <div className="flex gap-2">
              <input
                autoFocus
                value={name}
                maxLength={16}
                placeholder="Steve"
                onChange={(e) => setName(e.target.value)}
                onKeyDown={(e) => e.key === 'Enter' && ready && void add()}
                className={cn(inputCls, 'h-12 text-center text-sm')}
              />
              <Button variant="primary" size="lg" disabled={!ready} onClick={() => void add()} aria-label={warned ? 'Use it anyway' : 'Continue'}>
                {warned ? 'Use it anyway' : <ArrowRight className="size-4" />}
              </Button>
            </div>
            {warned ? <OwnedNameNote name={name} /> : null}
            <p className={cn('text-[13px] leading-relaxed', error ? 'text-destructive' : 'text-muted-foreground')}>
              {error ?? '3 to 16 letters, numbers or _. You play singleplayer and offline-mode servers, like play.kryo.to.'}
            </p>
          </div>
        ) : (
          <div className="grid w-full gap-3">
            <Caption>3 · What to play, {profile.name}</Caption>
            <div className="grid gap-2">
              {versions ? (
                <Button variant="primary" size="lg" onClick={() => onInstall(versions.latestRelease)}>
                  <Plus className="size-4" /> Minecraft {versions.latestRelease}
                </Button>
              ) : null}
              {!versions && versionsError ? (
                <>
                  <p role="alert" className="text-xs leading-relaxed text-destructive">
                    {versionsError}
                  </p>
                  <Button size="lg" onClick={onRetry}>
                    <RotateCw className="size-4" /> Try again
                  </Button>
                </>
              ) : (
                <Button size="lg" onClick={onBrowse}>
                  <Layers className="size-4" /> Pick another version
                </Button>
              )}
            </div>
          </div>
        )}
        <button type="button" onClick={onSkip} className="kryo-square text-xs text-muted-foreground hover:text-foreground">
          Skip
        </button>
      </div>
    </div>
  )
}
