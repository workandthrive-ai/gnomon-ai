import { none } from 'eve/channels/auth'
import { eveChannel } from 'eve/channels/eve'

// The server listens on 127.0.0.1 only, for the one test that started it.
export default eveChannel({ auth: [none()] })
