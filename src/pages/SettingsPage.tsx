import { Check, CircleUser, HardDrive, Info, Palette, SlidersHorizontal, type LucideIcon } from "lucide-react";
import { useState, type ReactNode } from "react";
import { Toggle } from "@/components/common/Field";
import { Page, PageHeader } from "@/components/common/Page";
import { Segmented } from "@/components/common/Segmented";
import { PawLogo } from "@/components/brand/PawLogo";
import { ProfileForm } from "@/components/settings/ProfileForm";
import { NAV_BY_ID } from "@/lib/nav";
import { ACCENTS, usePrefs } from "@/lib/prefs";
import { cn } from "@/lib/utils";

type Section = "profile" | "general" | "appearance" | "storage" | "about";

const SECTIONS: { id: Section; label: string; icon: LucideIcon }[] = [
  { id: "profile", label: "Profile", icon: CircleUser },
  { id: "general", label: "General", icon: SlidersHorizontal },
  { id: "appearance", label: "Appearance", icon: Palette },
  { id: "storage", label: "Storage", icon: HardDrive },
  { id: "about", label: "About", icon: Info },
];

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-6 border-b py-5 last:border-b-0">
      <span className="font-display text-[15px] font-medium tracking-wide">{label}</span>
      {children}
    </div>
  );
}

export function SettingsPage() {
  const nav = NAV_BY_ID.settings;
  const [section, setSection] = useState<Section>("profile");
  const { prefs, setPrefs } = usePrefs();

  return (
    <Page>
      <PageHeader title={nav.label} icon={nav.icon} color={nav.color} />

      <div className="grid grid-cols-[220px_1fr] gap-6">
        <aside className="glass flex h-fit flex-col gap-1 rounded-3xl p-2">
          {SECTIONS.map((s) => {
            const active = s.id === section;
            const Icon = s.icon;
            return (
              <button
                key={s.id}
                type="button"
                onClick={() => setSection(s.id)}
                className={cn(
                  "flex h-11 items-center gap-3 rounded-2xl px-4 font-display text-[14px] font-medium tracking-wide outline-none transition-colors",
                  active ? "bg-white/[0.07] text-foreground" : "text-muted-foreground hover:bg-white/[0.04] hover:text-foreground",
                )}
              >
                <Icon className="size-[18px]" style={active ? { color: nav.color } : undefined} strokeWidth={1.9} />
                {s.label}
              </button>
            );
          })}
        </aside>

        <div key={section} className="page-enter glass min-h-80 rounded-3xl px-8 py-3">
          {section === "profile" && <ProfileForm color={nav.color} />}

          {section === "appearance" && (
            <>
              <Row label="Accent">
                <div className="flex gap-2.5">
                  {ACCENTS.map((a) => {
                    const active = prefs.accent === a.id;
                    return (
                      <button
                        key={a.id}
                        type="button"
                        aria-label={a.label}
                        aria-pressed={active}
                        onClick={() => setPrefs({ accent: a.id })}
                        className="grid size-9 place-items-center rounded-full outline-none transition-transform duration-300 [transition-timing-function:var(--ease-spring)] hover:scale-110"
                        style={{
                          background: a.value,
                          boxShadow: active ? `0 0 0 3px var(--background), 0 0 0 5px ${a.value}, 0 0 18px ${a.value}` : undefined,
                        }}
                      >
                        {active && <Check className="size-4 text-[var(--primary-foreground)]" strokeWidth={3} />}
                      </button>
                    );
                  })}
                </div>
              </Row>
              <Row label="Message Style">
                <Segmented
                  value={prefs.chatStyle}
                  onChange={(chatStyle) => setPrefs({ chatStyle })}
                  options={[
                    { id: "story", label: "Story", color: nav.color },
                    { id: "bubbles", label: "Bubbles", color: nav.color },
                  ]}
                />
              </Row>
              <Row label="Reduce Motion">
                <Toggle label="Reduce Motion" checked={prefs.reduceMotion} onChange={(v) => setPrefs({ reduceMotion: v })} />
              </Row>
            </>
          )}

          {(section === "general" || section === "storage") && (
            <div className="grid min-h-72 place-items-center font-display text-lg text-muted-foreground">
              Nothing Here Yet
            </div>
          )}

          {section === "about" && (
            <div className="flex min-h-72 flex-col items-center justify-center gap-3">
              <PawLogo className="size-14" />
              <p className="font-display text-2xl font-semibold tracking-wide">WUPI</p>
              <p className="font-display text-sm tracking-[0.2em] text-muted-foreground">{__APP_VERSION__}</p>
            </div>
          )}
        </div>
      </div>
    </Page>
  );
}
