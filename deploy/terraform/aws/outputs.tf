output "cluster_name" {
  value = module.eks.cluster_name
}

output "bedrock_base_url" {
  value = "https://bedrock-runtime.${var.region}.amazonaws.com/openai/v1"
}

output "bedrock_secret_arn" {
  value = aws_secretsmanager_secret.bedrock_api_key.arn
}

output "gateway_role_arn" {
  value = aws_iam_role.gateway.arn
}
