(ns selected-map-options)

(defn validate-options [failed? supplied]
  (let [{:keys [exit-message options]}
        (if failed? {:exit-message "stop"} {:options supplied})]
    (if exit-message
      exit-message
      (every? options [:from]))))

(defn missing-options [failed? supplied]
  (let [{:keys [exit-message options]}
        (if failed? {:exit-message false} {:options supplied})]
    (if exit-message
      exit-message
      (every? options [:from]))))
