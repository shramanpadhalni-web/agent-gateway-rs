output "cluster_name" {
  value = google_container_cluster.gke.name
}

output "gateway_gsa" {
  description = "Set as iam.gke.io/gcp-service-account on the gateway's service account"
  value       = google_service_account.gateway.email
}
