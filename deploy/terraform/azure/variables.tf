variable "subscription_id" {
  type = string
}

variable "name" {
  type    = string
  default = "agentgw"
}

variable "environment" {
  type    = string
  default = "dev"
}

variable "location" {
  type    = string
  default = "westeurope"
}

variable "openai_location" {
  description = "Region of the Azure OpenAI account; pick one in your data boundary"
  type        = string
  default     = "swedencentral"
}

variable "vnet_cidr" {
  type    = string
  default = "10.30.0.0/16"
}

variable "namespace" {
  type    = string
  default = "ai-gateway"
}

variable "deployment_name" {
  type    = string
  default = "chat"
}

variable "model_name" {
  description = "Model name as listed for your region in Azure OpenAI"
  type        = string
}

variable "model_version" {
  type = string
}

variable "capacity_ktpm" {
  description = "Deployment capacity in thousands of tokens per minute"
  type        = number
  default     = 100
}

variable "aks_admin_group_object_ids" {
  description = "Entra ID groups with cluster admin; required because local accounts are disabled"
  type        = list(string)
}
