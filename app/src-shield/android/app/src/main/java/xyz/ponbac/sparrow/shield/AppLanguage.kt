package xyz.ponbac.sparrow.shield

/**
 * The language of what Android shows for the app outside its own window. Rust
 * sets it through [CastService.speak]. Use it on the main thread.
 */
internal object AppLanguage {
  var swedish = false

  fun text(english: String, swedish: String) = if (this.swedish) swedish else english
}
