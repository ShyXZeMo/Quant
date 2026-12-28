export interface Space {
  workspace: string
  username: string
}
export interface Access extends Space {
  admin: boolean
  home: string
  owner: string
  role: 'editor' | 'viewer'
}
