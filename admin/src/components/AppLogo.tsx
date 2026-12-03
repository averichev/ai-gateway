export function AppLogo({ dark, compact = false }: { dark: boolean; compact?: boolean }) {
  return (
    <picture className="app-logo">
      {compact && (
        <source media="(max-width: 640px)" srcSet="/brand/ai-gateway-mark.svg" width="64" height="64" />
      )}
      <img
        src={dark ? '/brand/ai-gateway-logo-on-dark.svg' : '/brand/ai-gateway-logo.svg'}
        width="336"
        height="64"
        alt="AI Gateway"
      />
    </picture>
  )
}
