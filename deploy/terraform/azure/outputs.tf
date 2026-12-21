output "openai_endpoint" {
  value = azurerm_cognitive_account.openai.endpoint
}

output "gateway_client_id" {
  description = "Set as azure.workload.identity/client-id on the gateway's service account"
  value       = azurerm_user_assigned_identity.gateway.client_id
}
