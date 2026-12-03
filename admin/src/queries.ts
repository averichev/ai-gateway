import { queryOptions } from '@tanstack/react-query'
import { fetchModelRoutes, fetchProviders, fetchTenants } from './api'

export function tenantList(userId?: string) {
  return queryOptions({
    queryKey: ['tenants', userId],
    queryFn: ({ signal }) => fetchTenants(signal),
    enabled: Boolean(userId),
  })
}

export function modelRoutes(tenantId: string) {
  return queryOptions({
    queryKey: ['model-routes', tenantId],
    queryFn: () => fetchModelRoutes(tenantId),
  })
}

export function providerList(tenantId: string) {
  return queryOptions({
    queryKey: ['providers', tenantId],
    queryFn: () => fetchProviders(tenantId),
  })
}
