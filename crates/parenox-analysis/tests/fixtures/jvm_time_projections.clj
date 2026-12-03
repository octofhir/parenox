(ns jvm-time-projections
  (:import [java.time LocalDateTime OffsetDateTime ZonedDateTime]
           [java.time.chrono ChronoZonedDateTime]))

;; Conversions used by Malli's malli.experimental.time.generator/-to-long.
(defn epoch-day [^LocalDateTime time]
  (.toEpochDay (.toLocalDate time)))

(defn second-of-day [^LocalDateTime time]
  (.toSecondOfDay (.toLocalTime time)))

(defn offset-millis [^OffsetDateTime time]
  (.toEpochMilli (.toInstant time)))

(defn zoned-millis [^ZonedDateTime time]
  (.toEpochMilli (.toInstant time)))

(defn interface-millis [^ChronoZonedDateTime time]
  (.toEpochMilli (.toInstant time)))

(defn nullable-date [present?]
  (let [^LocalDateTime time (when present? (LocalDateTime/of 1970 1 1 0 0))]
    (.toLocalDate time)))
